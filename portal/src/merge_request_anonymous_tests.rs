use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::{Branch, Repository};
use lore_wire::lore::thin_client::v1 as thin;
use serde_json::json;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use super::tests::{branch_hex, branch_id, BOB, BOB_HANDLE};
use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::review::NOW;
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, REPO_DENIED, USER_ID};
use crate::lore::fake_lore::FakeLore;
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
    let id: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect();
    Repository { id: Bytes::from(id), name: name.to_string(), default_branch_name: "main".to_string(), ..Default::default() }
}

fn lore() -> FakeLore {
    let fake = FakeLore::default();
    let mut state = fake.state.lock().unwrap();
    state.repositories = vec![repository(SHARED, "shared-game"), repository(PRIVATE, "private-tools")];
    state.public = vec![repository(SHARED, "shared-game"), repository(REPO_DENIED, "public-demo")];
    state.branches = vec![
        Branch { id: branch_id("main"), name: "main".to_string(), latest: Bytes::from_static(&[1; 32]), ..Default::default() },
        Branch { id: branch_id(SOURCE), name: SOURCE.to_string(), latest: Bytes::from_static(&[2; 32]), ..Default::default() },
    ];
    state.revision = Some(thin::Revision { signature: Bytes::from_static(&[2; 32]), number: 7, ..Default::default() });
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
        let reviews = &mut state.reviews;
        reviews.caller_id = USER_ID.to_string();
        reviews.users = vec![(USER_ID.to_string(), HANDLE.to_string()), (BOB.to_string(), BOB_HANDLE.to_string())];
        let mut seed = |repository: &str| {
            let mut mr = reviews.add(repository, &branch_hex(SOURCE), &branch_hex("main"), "Fog of war", BOB, "open");
            let id = mr["id"].as_str().unwrap().to_string();
            mr["draft"] = json!(1);
            mr["description"] = json!("Thicker fog over the north pass");
            *reviews.merge_requests.iter_mut().find(|m| m["id"] == id.as_str()).unwrap() = mr;
            let reviewer = json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": true, "rounds": 1 });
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
    let login = Login { access_token: issuer.mint_login(), refresh_token: None, expires };
    let cookie = random_token();
    portal.sessions.insert(cookie.clone(), Session::new(USER_ID.to_string(), HANDLE.to_string(), login), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Visit { _issuer: issuer, app, cookie, gateway, shared, private, denied }
}

impl Visit {
    async fn respond(&self, request: axum::http::request::Builder, signed_in: bool) -> (StatusCode, Option<String>, String) {
        let request = match signed_in {
            true => request.header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie)),
            false => request,
        };
        let response = self.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let location = response.headers().get(header::LOCATION).map(|l| l.to_str().unwrap().to_string());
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
    assert!(calls.iter().any(|(p, _)| *p == get) && calls.iter().any(|(p, _)| *p == timeline), "{calls:?}");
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
    for hidden in ["Mark ready", "Resolve thread", "Leave a comment", "Submit review", "Save reviewers", REMOVED] {
        assert!(!body.contains(hidden), "{hidden} shown: {body}");
    }
    assert!(!body.contains(&format!(r#"action="{href}"#)), "a form of the merge request: {body}");
    assert!(!body.contains(BOB) && !body.contains(USER_ID), "a user id on the page: {body}");
    assert!(!body.contains(crate::browse_pages::tests::STALE), "a public read is a whole answer: {body}");
}

#[tokio::test]
async fn a_visitor_reads_a_public_merge_request_through_the_public_ops() {
    let v = visit(true).await;
    let path = format!("/r/{SHARED}/mr/{}", v.shared);
    let (status, body) = v.page(&path, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_read_only(&body, &path);
    assert!(body.contains(SIGN_IN), "the sign-in link in place of the comment box: {body}");
    assert!(!body.contains("<form") && !body.contains("csrf"), "a visitor gets no form: {body}");
    assert!(!body.contains("(you)") && !body.contains(HANDLE), "the visitor is nobody on the page: {body}");
    assert_public_reads(&v.page_review_calls(), &v.shared);
}

#[tokio::test]
async fn a_signed_in_user_without_a_grant_reads_a_public_merge_request_the_same_way() {
    let v = visit(true).await;
    let path = format!("/r/{REPO_DENIED}/mr/{}", v.denied);
    let (status, body) = v.page(&path, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_read_only(&body, &path);
    assert!(!body.contains(SIGN_IN), "a signed-in user is not asked to sign in: {body}");
    assert_public_reads(&v.page_review_calls(), &v.denied);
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
    assert_eq!(private, unknown, "a private repository is told apart from an unknown one");
    assert_eq!(private, missing, "a private repository is told apart from a missing merge request");
    assert!(!private.contains("Fog of war"), "{private}");
    let calls = v.page_review_calls();
    assert!(calls.iter().all(|(p, b)| p.starts_with("/review/public/") && b.is_none()), "{calls:?}");
    assert!(!calls.iter().any(|(p, _)| p.contains(&v.private)), "a private repository's merge request is never read: {calls:?}");
}

#[tokio::test]
async fn every_form_of_the_merge_request_sends_a_visitor_to_sign_in() {
    let v = visit(true).await;
    for op in ["comment", "resolve", "review", "close", "reopen", "ready", "reviewers", "edit"] {
        let path = format!("/r/{SHARED}/mr/{}/{op}", v.shared);
        let request = Request::post(&path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let (status, location, _) = v.respond(request, false).await;
        assert!(status.is_redirection(), "{op}: {status}");
        assert!(location.as_deref().is_some_and(|l| l.starts_with("/login")), "{op}: {location:?}");
    }
    assert_eq!(v.page_review_calls(), Vec::new(), "no review call for a visitor's form");
}

#[tokio::test]
async fn with_no_anonymous_client_the_page_sends_a_visitor_to_sign_in() {
    let v = visit(false).await;
    let (status, location, _) = v.respond(Request::get(format!("/r/{SHARED}/mr/{}", v.shared)), false).await;
    assert!(status.is_redirection(), "{status}");
    assert!(location.as_deref().is_some_and(|l| l.starts_with("/login")), "{location:?}");
    assert_eq!(v.page_review_calls(), Vec::new());
}
