use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::{Branch, BranchPoint, Fragment, Repository};
use lore_wire::lore::thin_client::v1 as thin;
use lore_wire::urc::model::Revision as ListedRevision;
use serde_json::json;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use super::tests::{branch_hex, branch_id, sig, sig_hex, BOB, BOB_HANDLE};
use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::review::NOW;
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, REPO_DENIED, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::merge_request_files::tests::{modified, text, NEW, OLD};
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const SHARED: &str = "0123456789abcdef0123456789abcdef";
const PRIVATE: &str = "fedcba9876543210fedcba9876543210";
const UNKNOWN: &str = "abababababababababababababababab";
const SOURCE: &str = "feature/fog";
const REMOVED: &str = "00000000-0000-4000-8000-00000000beef";
const NO_SUCH_MR: &str = "00000000-0000-4000-8000-0000000000ff";
const SIGN_IN: &str = r#"<a href="/login">Sign in to comment or review</a>"#;

struct Visit {
    _issuer: FakeIssuer,
    app: Router,
    cookie: String,
    gateway: FakeGateway,
    shared: String,
    private: String,
    denied: String,
}

fn repository(hex: &str, name: &str) -> Repository {
    let id: Vec<u8> = (0..16)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    Repository {
        id: Bytes::from(id),
        name: name.to_string(),
        default_branch_name: "main".to_string(),
        ..Default::default()
    }
}

fn lore() -> FakeLore {
    let fake = FakeLore::default();
    let mut state = fake.state.lock().unwrap();
    state.repositories = vec![repository(SHARED, "shared-game"), repository(PRIVATE, "private-tools")];
    state.public = vec![
        repository(SHARED, "shared-game"),
        repository(REPO_DENIED, "public-demo"),
    ];
    state.branches = vec![
        Branch {
            id: branch_id("main"),
            name: "main".to_string(),
            latest: Bytes::from_static(&[1; 32]),
            ..Default::default()
        },
        Branch {
            id: branch_id(SOURCE),
            name: SOURCE.to_string(),
            latest: Bytes::from_static(&[2; 32]),
            stack: vec![BranchPoint {
                branch_id: branch_id("main"),
                revision_signature: sig(1),
            }],
            ..Default::default()
        },
    ];
    for n in 1..=2u8 {
        let revision = ListedRevision {
            id: sig(n),
            commit_message: format!("Change {n}"),
            created_by: BOB.to_string(),
            number: u64::from(n),
            parent_self: (n > 1).then(|| sig(n - 1)),
            ..Default::default()
        };
        state.graph.insert(sig(n).to_vec(), revision);
    }
    state.diff = vec![modified("a.txt")];
    for (hash, new) in [(OLD, false), (NEW, true)] {
        let bytes = text(new);
        let size = bytes.len();
        state.blobs.insert(
            vec![hash; 2],
            (
                Fragment {
                    flags: 0,
                    size_payload: size as _,
                    size_content: size as _,
                },
                bytes,
            ),
        );
    }
    state.revision = Some(thin::Revision {
        signature: Bytes::from_static(&[2; 32]),
        number: 7,
        ..Default::default()
    });
    drop(state);
    fake
}

async fn visit(anonymous: bool) -> Visit {
    let fake = lore();
    let issuer = FakeIssuer::start().await;
    issuer.set_public(&[SHARED, REPO_DENIED]);
    let gateway = FakeGateway::over(&fake);
    let (shared, private, denied) = {
        let mut state = gateway.state.lock().unwrap();
        state.users = vec![json!({ "id": BOB, "handle": BOB_HANDLE, "display_name": "Bob" })];
        let reviews = &mut state.reviews;
        reviews.caller_id = USER_ID.to_string();
        reviews.users = vec![
            (USER_ID.to_string(), HANDLE.to_string()),
            (BOB.to_string(), BOB_HANDLE.to_string()),
        ];
        let mut seed = |repository: &str| {
            let mut mr = reviews.add(
                repository,
                &branch_hex(SOURCE),
                &branch_hex("main"),
                "Fog of war",
                BOB,
                "open",
            );
            let id = mr["id"].as_str().unwrap().to_string();
            mr["draft"] = json!(1);
            mr["source_head"] = json!(sig_hex(2));
            mr["base_head"] = json!(sig_hex(1));
            mr["description"] = json!("Thicker fog over the north pass");
            *reviews
                .merge_requests
                .iter_mut()
                .find(|m| m["id"] == id.as_str())
                .unwrap() = mr;
            let reviewer =
                json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": true, "rounds": 1 });
            reviews.reviewers.insert(id.clone(), vec![reviewer]);
            let comment = json!({
                "id": "00000000-0000-4000-9000-000000000001", "author_id": BOB, "author_handle": BOB_HANDLE,
                "body": "Checked the pass at dusk", "file": "", "line": 0, "side": "", "revision": "", "thread_root": "",
                "resolved": 0, "created_at": NOW,
            });
            reviews.comments.entry(id.clone()).or_default().push(comment);
            reviews.push_timeline(&id, "reviewed", BOB, BOB_HANDLE, "approve");
            reviews.push_timeline(&id, "reviewers", BOB, BOB_HANDLE, &format!("-{REMOVED}"));
            id
        };
        (seed(SHARED), seed(PRIVATE), seed(REPO_DENIED))
    };
    let addr = fake.serve(None).await;
    let served = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{served}"));
    if anonymous {
        vars.insert(config::PUBLIC_CLIENT_ID, PUBLIC_CLIENT_ID.to_string());
        vars.insert(config::PUBLIC_CLIENT_SECRET, PUBLIC_CLIENT_SECRET.to_string());
    }
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires,
    };
    let cookie = random_token();
    portal.sessions.insert(
        cookie.clone(),
        Session::new(USER_ID.to_string(), HANDLE.to_string(), login),
        expires,
        now,
    );
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Visit {
        _issuer: issuer,
        app,
        cookie,
        gateway,
        shared,
        private,
        denied,
    }
}

impl Visit {
    async fn respond(
        &self,
        request: axum::http::request::Builder,
        signed_in: bool,
    ) -> (StatusCode, Option<String>, String) {
        let request = match signed_in {
            true => request.header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie)),
            false => request,
        };
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let location = response
            .headers()
            .get(header::LOCATION)
            .map(|l| l.to_str().unwrap().to_string());
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, location, String::from_utf8(body.to_vec()).unwrap())
    }

    async fn page(&self, path: &str, signed_in: bool) -> (StatusCode, String) {
        let (status, location, body) = self.respond(Request::get(path), signed_in).await;
        assert_eq!(location, None, "{path}: a page, never a redirect");
        (status, body)
    }

    fn page_review_calls(&self) -> Vec<(String, Option<String>)> {
        let calls = self.gateway.calls().into_iter();
        let calls = calls.filter(|c| c.path.starts_with("/review/") && !c.is_shell_count(USER_ID));
        calls.map(|c| (c.path, c.bearer)).collect()
    }
}

fn assert_public_reads(calls: &[(String, Option<String>)], mr: &str) {
    assert!(!calls.is_empty(), "the page read the merge request");
    let get = format!("/review/public/merge-requests/{mr}/get");
    let timeline = format!("/review/public/merge-requests/{mr}/timeline");
    for (path, bearer) in calls {
        assert!(*path == get || *path == timeline, "only the public reads: {calls:?}");
        assert_eq!(*bearer, None, "a public read carries no bearer: {calls:?}");
    }
    assert!(
        calls.iter().any(|(p, _)| *p == get) && calls.iter().any(|(p, _)| *p == timeline),
        "{calls:?}"
    );
}

fn assert_read_only(body: &str, mr_path: &str) {
    for shown in [
        "Fog of war",
        "Thicker fog over the north pass",
        r#"<span class="badge plain">draft</span>"#,
        r#"<span class="rs approved">"#,
        "Approved",
        "Checked the pass at dusk",
        "unknown user",
        BOB_HANDLE,
    ] {
        assert!(body.contains(shown), "{shown} missing: {body}");
    }
    let href = super::tests::escaped(mr_path);
    for hidden in [
        "Mark ready",
        "Resolve thread",
        "Leave a comment",
        "Submit review",
        "Save reviewers",
        REMOVED,
    ] {
        assert!(!body.contains(hidden), "{hidden} shown: {body}");
    }
    assert!(
        !body.contains(&format!(r#"action="{href}"#)),
        "a form of the merge request: {body}"
    );
    assert!(
        !body.contains(BOB) && !body.contains(USER_ID),
        "a user id on the page: {body}"
    );
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a public read is a whole answer: {body}"
    );
}

#[tokio::test]
async fn a_visitor_reads_a_public_merge_request_through_the_public_ops() {
    let v = visit(true).await;
    let path = format!("/r/{SHARED}/mr/{}", v.shared);
    let (status, body) = v.page(&path, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_read_only(&body, &path);
    assert!(
        body.contains(SIGN_IN),
        "the sign-in link in place of the comment box: {body}"
    );
    assert!(
        !body[body.find("<main").unwrap()..].contains("<form") && !body.contains("csrf"),
        "a visitor gets no form besides the header's search box: {body}"
    );
    assert!(
        !body.contains("(you)") && !body.contains(HANDLE),
        "the visitor is nobody on the page: {body}"
    );
    assert_public_reads(&v.page_review_calls(), &v.shared);
}

#[tokio::test]
async fn a_public_reader_is_told_code_owners_are_awaited_and_no_name_even_if_the_answer_carried_one() {
    let v = visit(true).await;
    let owners = json!({
        "state": "known", "awaited": true, "lifted": "",
        "rules": [{ "pattern": "Content/Maps/", "state": "waiting", "owners": [{ "handle": "elena.r", "may_review": true }] }],
    });
    let lines = vec!["waiting for code owners".to_string()];
    for mr in [&v.shared, &v.denied] {
        let mut state = v.gateway.state.lock().unwrap();
        let reviews = &mut state.reviews;
        reviews.code_owners.insert(mr.clone(), (owners.clone(), lines.clone()));
        for request in reviews.merge_requests.iter_mut() {
            request["draft"] = json!(0);
        }
    }
    for (path, signed_in) in [
        (format!("/r/{SHARED}/mr/{}", v.shared), false),
        (format!("/r/{REPO_DENIED}/mr/{}", v.denied), true),
    ] {
        let (status, body) = v.page(&path, signed_in).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = &body[body.find(r#"<div class="mbox""#).expect("a merge box")..];
        assert!(shown.contains("Code owners are awaited"), "{shown}");
        for hidden in [
            "elena.r",
            "Content",
            "Ask the owners",
            "ask-owners",
            "approval at this revision meets",
        ] {
            assert!(!shown.contains(hidden), "{hidden} shown: {shown}");
        }
    }
}

#[tokio::test]
async fn a_signed_in_user_without_a_grant_reads_a_public_merge_request_the_same_way() {
    let v = visit(true).await;
    let path = format!("/r/{REPO_DENIED}/mr/{}", v.denied);
    let (status, body) = v.page(&path, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_read_only(&body, &path);
    assert!(
        !body.contains(SIGN_IN),
        "a signed-in user is not asked to sign in: {body}"
    );
    assert_public_reads(&v.page_review_calls(), &v.denied);
}

#[tokio::test]
async fn a_public_read_of_the_checks_holds_the_name_state_and_time_only() {
    let v = visit(true).await;
    let secret = |repository: &str| {
        json!({
            "context": format!("build/{repository}"), "state": "failure", "description": "agent on buildbox-7 failed",
            "url": "https://ci.internal.example/job/41", "reporter_handle": "Jonas#4821", "updated_at": NOW,
        })
    };
    {
        let mut state = v.gateway.state.lock().unwrap();
        state.reviews.required_checks = (vec!["build/shared".to_string()], 1);
        state
            .reviews
            .statuses
            .insert((SHARED.to_string(), sig_hex(2)), vec![secret("shared")]);
        state
            .reviews
            .statuses
            .insert((REPO_DENIED.to_string(), sig_hex(2)), vec![secret("denied")]);
    }
    for (path, signed_in, context) in [
        (format!("/r/{SHARED}/mr/{}", v.shared), false, "build&#x2f;shared"),
        (format!("/r/{REPO_DENIED}/mr/{}", v.denied), true, "build&#x2f;denied"),
    ] {
        let (status, body) = tokio::time::timeout(Duration::from_secs(60), v.page(&path, signed_in))
            .await
            .expect("the page answers in time");
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains(r#"aria-label="Checks""#) && body.contains(context),
            "{path}: {body}"
        );
        assert!(
            body.contains("Failed") && !body.contains("<th>Details</th>"),
            "{path}: {body}"
        );
        for secret in ["buildbox-7", "ci.internal.example", "Jonas", "4821"] {
            assert!(!body.contains(secret), "{path}: {secret} on the page: {body}");
        }
    }
}

#[tokio::test]
async fn private_unknown_and_missing_are_the_one_not_found_page() {
    let v = visit(true).await;
    let (status, private) = v.page(&format!("/r/{PRIVATE}/mr/{}", v.private), false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{private}");
    let (status, unknown) = v.page(&format!("/r/{UNKNOWN}/mr/{}", v.shared), false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
    let (status, missing) = v.page(&format!("/r/{SHARED}/mr/{NO_SUCH_MR}"), false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        private, unknown,
        "a private repository is told apart from an unknown one"
    );
    assert_eq!(
        private, missing,
        "a private repository is told apart from a missing merge request"
    );
    assert!(!private.contains("Fog of war"), "{private}");
    let calls = v.page_review_calls();
    assert!(
        calls
            .iter()
            .all(|(p, b)| p.starts_with("/review/public/") && b.is_none()),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|(p, _)| p.contains(&v.private)),
        "a private repository's merge request is never read: {calls:?}"
    );
}

#[tokio::test]
async fn every_form_of_the_merge_request_sends_a_visitor_to_sign_in() {
    let v = visit(true).await;
    for op in [
        "comment",
        "resolve",
        "review",
        "close",
        "reopen",
        "ready",
        "reviewers",
        "edit",
    ] {
        let path = format!("/r/{SHARED}/mr/{}/{op}", v.shared);
        let request = Request::post(&path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let (status, location, _) = v.respond(request, false).await;
        assert!(status.is_redirection(), "{op}: {status}");
        assert!(
            location.as_deref().is_some_and(|l| l.starts_with("/login")),
            "{op}: {location:?}"
        );
    }
    assert_eq!(v.page_review_calls(), Vec::new(), "no review call for a visitor's form");
}

#[tokio::test]
async fn with_no_anonymous_client_the_page_sends_a_visitor_to_sign_in() {
    let v = visit(false).await;
    let (status, location, _) = v
        .respond(Request::get(format!("/r/{SHARED}/mr/{}", v.shared)), false)
        .await;
    assert!(status.is_redirection(), "{status}");
    assert!(
        location.as_deref().is_some_and(|l| l.starts_with("/login")),
        "{location:?}"
    );
    assert_eq!(v.page_review_calls(), Vec::new());
}

fn assert_visitor_page(body: &str, signed_in: bool) {
    assert!(body.contains("Fog of war"), "{body}");
    if signed_in {
        assert!(
            !body.contains("/files/comment")
                && !body.contains("/files/viewed")
                && !body.contains("/review\"")
                && !body.contains("/edit\""),
            "a form of the merge request: {body}"
        );
    } else {
        assert!(
            !body.contains(r#"method="post""#) && !body.contains("csrf"),
            "a read-only page has no write form: {body}"
        );
    }
    assert!(
        !body.contains(BOB) && !body.contains(USER_ID),
        "a user id on the page: {body}"
    );
    assert!(
        !body.contains("Mark viewed") && !body.contains("Comment on file"),
        "a write control: {body}"
    );
    assert!(
        !body.contains("&line=") && !body.contains("/files/comment"),
        "a line link or comment form: {body}"
    );
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a read of the whole page is not partial: {body}"
    );
}

fn assert_diff_drawn(body: &str, tab: &str) {
    assert!(body.contains("a.txt"), "{tab}: the diff section is missing: {body}");
}

fn is_viewed_read(path: &str) -> bool {
    path.contains("viewed") || path.ends_with("/list")
}

#[tokio::test]
async fn a_visitor_reads_the_revisions_and_files_pages_through_the_public_ops() {
    let v = visit(true).await;
    for tab in ["revisions", "files"] {
        let (status, body) = v.page(&format!("/r/{SHARED}/mr/{}/{tab}", v.shared), false).await;
        assert_eq!(status, StatusCode::OK, "{tab}: {body}");
        assert_visitor_page(&body, false);
        if tab == "files" {
            assert_diff_drawn(&body, tab);
        }
        let calls = v.page_review_calls();
        assert!(
            !calls.is_empty()
                && calls
                    .iter()
                    .all(|(p, b)| p.starts_with("/review/public/") && b.is_none()),
            "{tab}: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|(p, _)| *p == format!("/review/public/merge-requests/{}/get", v.shared)),
            "{tab}: {calls:?}"
        );
        assert!(!calls.iter().any(|(p, _)| is_viewed_read(p)), "{tab}: {calls:?}");
    }
    assert_public_names(&v, SHARED);
}

/// The page's account names are one `lorehub.publicUsers` call on `repository` for `BOB`, the API key alone.
fn assert_public_names(v: &Visit, repository: &str) {
    let calls: Vec<_> = v
        .gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/users"))
        .collect();
    assert_eq!(calls.len(), 1, "the revisions tab's one name read: {calls:?}");
    let call = &calls[0];
    assert_eq!(call.path, format!("/lorehub/public/repositories/{repository}/users"));
    assert_eq!(call.bearer, None);
    assert_eq!(call.api_key.as_ref(), crate::tests::complete().get(&config::API_KEY));
    assert_eq!(call.body, json!({ "ids": [BOB] }));
}

#[tokio::test]
async fn a_user_without_a_grant_gets_the_files_page_with_no_viewed_read_and_no_forms() {
    let v = visit(true).await;
    let (status, body) = v
        .page(
            &format!("/r/{REPO_DENIED}/mr/{}/files?file=a.txt&line=10&side=new", v.denied),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_visitor_page(&body, true);
    assert_diff_drawn(&body, "files");
    assert!(!body.contains("Which files you viewed"), "{body}");
    let calls = v.page_review_calls();
    assert!(
        calls
            .iter()
            .all(|(p, b)| p.starts_with("/review/public/") && b.is_none()),
        "{calls:?}"
    );
    assert!(!calls.iter().any(|(p, _)| is_viewed_read(p)), "{calls:?}");
    let (status, body) = v
        .page(&format!("/r/{REPO_DENIED}/mr/{}/revisions", v.denied), true)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_visitor_page(&body, true);
    assert!(body.contains(BOB_HANDLE), "{body}");
    assert_public_names(&v, REPO_DENIED);
}

#[tokio::test]
async fn a_user_with_a_grant_still_reads_the_viewed_marks_on_the_files_page() {
    let v = visit(true).await;
    let (status, body) = v.page(&format!("/r/{SHARED}/mr/{}/files", v.shared), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        v.page_review_calls()
            .iter()
            .any(|(p, b)| is_viewed_read(p) && b.is_some()),
        "{:?}",
        v.page_review_calls()
    );
}

#[tokio::test]
async fn private_and_unknown_are_the_not_found_page_on_the_revisions_and_files_pages() {
    let v = visit(true).await;
    for tab in ["revisions", "files"] {
        let (status, private) = v.page(&format!("/r/{PRIVATE}/mr/{}/{tab}", v.private), false).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{private}");
        let (status, unknown) = v.page(&format!("/r/{UNKNOWN}/mr/{}/{tab}", v.shared), false).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
        assert_eq!(private, unknown, "{tab}");
        assert!(!private.contains("Fog of war"), "{private}");
    }
}

#[tokio::test]
async fn the_files_forms_send_a_visitor_to_sign_in() {
    let v = visit(true).await;
    for op in ["files/comment", "files/viewed"] {
        let path = format!("/r/{SHARED}/mr/{}/{op}", v.shared);
        let request = Request::post(&path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let (status, location, _) = v.respond(request, false).await;
        assert!(status.is_redirection(), "{op}: {status}");
        assert!(
            location.as_deref().is_some_and(|l| l.starts_with("/login")),
            "{op}: {location:?}"
        );
    }
    assert_eq!(v.page_review_calls(), Vec::new());
}

#[tokio::test]
async fn with_no_anonymous_client_the_revisions_and_files_pages_send_a_visitor_to_sign_in() {
    let v = visit(false).await;
    for tab in ["revisions", "files"] {
        let (status, location, _) = v
            .respond(Request::get(format!("/r/{SHARED}/mr/{}/{tab}", v.shared)), false)
            .await;
        assert!(status.is_redirection(), "{tab}: {status}");
        assert!(
            location.as_deref().is_some_and(|l| l.starts_with("/login")),
            "{tab}: {location:?}"
        );
    }
    assert_eq!(v.page_review_calls(), Vec::new());
}

fn seed_lists(v: &Visit, repository: &str) {
    let mut state = v.gateway.state.lock().unwrap();
    let reviews = &mut state.reviews;
    reviews.add(
        repository,
        &branch_hex(SOURCE),
        &branch_hex("main"),
        "Clear skies",
        BOB,
        "open",
    );
    reviews.add(
        repository,
        &branch_hex(SOURCE),
        &branch_hex("main"),
        "Merged fog",
        BOB,
        "merged",
    );
}

fn assert_visitor_list(body: &str, repository: &str) {
    assert!(body.contains("Clear skies"), "{body}");
    assert!(body.contains("Merged fog"), "the recently merged panel: {body}");
    assert!(
        body.contains(&super::tests::escaped(&format!("/r/{repository}/merge-requests"))),
        "{body}"
    );
    assert!(
        !body.contains("New merge request"),
        "a visitor opens no merge request: {body}"
    );
    assert!(
        !body.contains(r#"method="post""#) && !body.contains("csrf"),
        "a read-only page has no write form: {body}"
    );
    assert!(
        !body.contains(r#"name="author""#) && !body.contains(r#"name="reviewer""#),
        "no user filter: {body}"
    );
    assert!(
        !body.contains(BOB) && !body.contains(USER_ID),
        "a user id on the page: {body}"
    );
    assert!(
        !body.contains(crate::browse_pages::tests::STALE),
        "a public read is a whole answer: {body}"
    );
}

fn assert_public_lists(calls: &[(String, Option<String>)]) {
    assert!(!calls.is_empty(), "the page read the list");
    for (path, bearer) in calls {
        assert_eq!(
            path, "/review/public/merge-requests/list",
            "only the public list: {calls:?}"
        );
        assert_eq!(*bearer, None, "a public read carries no bearer: {calls:?}");
    }
}

#[tokio::test]
async fn a_visitor_reads_the_open_and_merged_lists_of_a_public_repository_through_the_public_op() {
    let v = visit(true).await;
    seed_lists(&v, SHARED);
    let (status, body) = v
        .page(
            &format!("/r/{SHARED}/merge-requests?author={BOB}&reviewer={BOB}"),
            false,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_visitor_list(&body, SHARED);
    assert_public_lists(&v.page_review_calls());
    let (status, merged) = v.page(&format!("/r/{SHARED}/merge-requests?tab=merged"), false).await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert!(
        merged.contains("Merged fog") && !merged.contains("Clear skies"),
        "{merged}"
    );
    assert_public_lists(&v.page_review_calls());
}

#[tokio::test]
async fn a_signed_in_user_without_a_grant_gets_the_repository_list_through_the_public_op() {
    let v = visit(true).await;
    seed_lists(&v, REPO_DENIED);
    let (status, body) = v.page(&format!("/r/{REPO_DENIED}/merge-requests"), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Clear skies") && body.contains("Merged fog"), "{body}");
    assert!(!body.contains(r#"name="author""#) && !body.contains(BOB), "{body}");
    assert_public_lists(&v.page_review_calls());
}

#[tokio::test]
async fn a_user_with_a_grant_still_lists_through_review_list_with_the_user_filters() {
    let v = visit(true).await;
    seed_lists(&v, SHARED);
    let (status, body) = v.page(&format!("/r/{SHARED}/merge-requests"), true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("New merge request") && body.contains(r#"name="author""#),
        "{body}"
    );
    let calls = v.page_review_calls();
    assert!(
        !calls.is_empty()
            && calls
                .iter()
                .all(|(p, b)| p == "/review/merge-requests/list" && b.is_some()),
        "{calls:?}"
    );
}

#[tokio::test]
async fn private_and_unknown_are_the_one_not_found_page_on_the_repository_list() {
    let v = visit(true).await;
    seed_lists(&v, PRIVATE);
    let (status, private) = v.page(&format!("/r/{PRIVATE}/merge-requests"), false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{private}");
    let (status, unknown) = v.page(&format!("/r/{UNKNOWN}/merge-requests"), false).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
    assert_eq!(
        private, unknown,
        "a private repository is told apart from an unknown one"
    );
    assert!(!private.contains("Clear skies"), "{private}");
    assert_eq!(
        v.page_review_calls(),
        Vec::new(),
        "nothing of a private repository is listed"
    );
}

#[tokio::test]
async fn the_cross_repository_lists_still_send_a_visitor_to_sign_in() {
    let v = visit(true).await;
    for path in ["/merge-requests", "/merge-requests/new"] {
        let (status, location, _) = v.respond(Request::get(path), false).await;
        assert!(status.is_redirection(), "{path}: {status}");
        assert!(
            location.as_deref().is_some_and(|l| l.starts_with("/login")),
            "{path}: {location:?}"
        );
    }
    assert_eq!(v.page_review_calls(), Vec::new());
}

#[tokio::test]
async fn with_no_anonymous_client_the_repository_list_sends_a_visitor_to_sign_in() {
    let v = visit(false).await;
    let (status, location, _) = v
        .respond(Request::get(format!("/r/{SHARED}/merge-requests")), false)
        .await;
    assert!(status.is_redirection(), "{status}");
    assert!(
        location.as_deref().is_some_and(|l| l.starts_with("/login")),
        "{location:?}"
    );
    assert_eq!(v.page_review_calls(), Vec::new());
}

#[tokio::test]
async fn a_visitor_sees_the_merged_request_of_a_branch_and_no_delete_control() {
    let test = async {
        let v = visit(true).await;
        {
            let mut state = v.gateway.state.lock().unwrap();
            let mr = state
                .reviews
                .merge_requests
                .iter_mut()
                .find(|m| m["id"] == v.shared.as_str())
                .unwrap();
            mr["state"] = json!("merged");
            mr["draft"] = json!(0);
            mr["source_head"] = json!("02".repeat(32));
        }
        let (status, body) = v.page(&format!("/r/{SHARED}/mr/{}", v.shared), false).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("Merged into <span class=\"ref\">main</span>."), "{body}");
        assert!(!body.contains("Delete source branch"), "{body}");
        let (status, body) = v.page(&format!("/r/{SHARED}/branches"), false).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(r#"<span class="badge accent">merged</span>"#), "{body}");
        assert!(!body.contains("Delete merged branches"), "{body}");
        let merged: Vec<_> = v
            .gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.ends_with("/merged-sources"))
            .map(|c| (c.path, c.bearer))
            .collect();
        assert_eq!(
            merged,
            [(format!("/review/public/repositories/{SHARED}/merged-sources"), None)]
        );
    };
    tokio::time::timeout(Duration::from_secs(30), test)
        .await
        .expect("the test ran past its time limit");
}

#[tokio::test]
async fn a_visitor_and_a_public_reader_get_no_merge_button_on_a_ready_request() {
    let v = visit(true).await;
    {
        let mut state = v.gateway.state.lock().unwrap();
        for request in state.reviews.merge_requests.iter_mut() {
            request["draft"] = json!(0);
        }
    }
    for (path, signed_in) in [
        (format!("/r/{SHARED}/mr/{}", v.shared), false),
        (format!("/r/{REPO_DENIED}/mr/{}?confirm=merge", v.denied), true),
    ] {
        let (status, body) = v.page(&path, signed_in).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("Ready to merge"), "{body}");
        assert!(
            !body.contains("data-merge") && !body.contains(r#"data-open="merge""#),
            "a merge button for {path}: {body}"
        );
    }
}
