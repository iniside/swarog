use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::{Address, Fragment, Repository, RevisionIdentifier};
use lore_wire::lore::thin_client::v1::revision::Parent;
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{Action, DiffChange, NodeType, Revision, RevisionDiffResponse};
use serde_json::json;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::browse_pages::tests::{lore, REPO, STALE};
use crate::config;
use crate::fake_gateway::review::NOW;
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, REPO_DENIED, USER_ID};
use crate::pages_history::hex;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const OLD: u8 = 0xa1;
const NEW: u8 = 0xb2;

fn full_sig(n: u8) -> Bytes {
    Bytes::from(vec![n; 32])
}

fn text_bytes(new: bool) -> Vec<u8> {
    (1..=20)
        .map(|i| {
            if new && i == 10 {
                "L10 new\n".to_string()
            } else {
                format!("l{i}\n")
            }
        })
        .collect::<String>()
        .into_bytes()
}

fn modified(path: &str) -> RevisionDiffResponse {
    let address = |n: u8| {
        Some(Address {
            hash: Bytes::from(vec![n; 2]),
            context: Bytes::new(),
        })
    };
    let change = DiffChange {
        path: path.to_string(),
        action: Action::Keep as i32,
        node_type: NodeType::File as i32,
        content_from: address(OLD),
        content_to: address(NEW),
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Change(change)),
    }
}

struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    session_cookie: String,
    csrf: String,
    gateway: FakeGateway,
    rev_hex: String,
}

async fn fixture() -> Fixture {
    let fake = lore(Vec::new());
    let rev_sig = full_sig(3);
    let rev_hex = hex(&rev_sig);
    {
        let mut state = fake.state.lock().unwrap();
        state.public = state.repositories.clone();
        let branch_id = state.branches[0].id.clone();
        state.branches[0].latest = rev_sig.clone();
        state.revisions.insert(
            rev_sig.to_vec(),
            Revision {
                signature: rev_sig.clone(),
                identifier: Some(RevisionIdentifier { branch_id, number: 3 }),
                commit_message: "Fix fog".to_string(),
                created_by: USER_ID.to_string(),
                number: 3,
                parent_self: Some(Parent {
                    signature: full_sig(2),
                    identifier: None,
                }),
                ..Default::default()
            },
        );
        state.diff = vec![modified("src/a.txt")];
        for (hash, new) in [(OLD, false), (NEW, true)] {
            let bytes = text_bytes(new);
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
    }
    let issuer = FakeIssuer::start().await;
    issuer.set_public(&[REPO]);
    let gateway = FakeGateway::over(&fake);
    {
        let mut state = gateway.state.lock().unwrap();
        state.reviews.caller_id = USER_ID.to_string();
        state.reviews.users = vec![(USER_ID.to_string(), HANDLE.to_string())];
        state.users = vec![json!({ "id": USER_ID, "handle": HANDLE, "display_name": "Ann" })];
    }
    let addr = fake.serve(None).await;
    let gw_addr = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gw_addr}"));
    vars.insert(config::PUBLIC_CLIENT_ID, PUBLIC_CLIENT_ID.to_string());
    vars.insert(config::PUBLIC_CLIENT_SECRET, PUBLIC_CLIENT_SECRET.to_string());
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires,
    };
    let session_cookie = random_token();
    let session = Session::new(USER_ID.to_string(), HANDLE.to_string(), login);
    let csrf = session.csrf.clone();
    portal.sessions.insert(session_cookie.clone(), session, expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        _issuer: issuer,
        app,
        session_cookie,
        csrf,
        gateway,
        rev_hex,
    }
}

impl Fixture {
    fn rev_path(&self) -> String {
        format!("/r/{REPO}/rev/{}", self.rev_hex)
    }

    async fn get(&self, path: &str, signed_in: bool) -> (StatusCode, String) {
        let mut request = Request::get(path);
        if signed_in {
            request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.session_cookie));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    async fn post_comment(&self, form: &str, signed_in: bool) -> (StatusCode, Option<String>, String) {
        let mut request = Request::post(format!("{}/comment", self.rev_path()))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if signed_in {
            request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.session_cookie));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(form.to_string())).unwrap())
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
}

/// A status of the revision with what only a member may see.
fn reported(state: &str) -> serde_json::Value {
    json!({
        "context": "build/win64", "state": state, "description": "agent on buildbox-7",
        "url": "https://ci.internal.example/41", "reporter_handle": "Jonas#4821", "updated_at": NOW,
    })
}

impl Fixture {
    fn report(&self, statuses: Vec<serde_json::Value>) {
        let mut state = self.gateway.state.lock().unwrap();
        state
            .reviews
            .statuses
            .insert((REPO.to_string(), self.rev_hex.clone()), statuses);
    }

    /// The revision page, `/` unescaped; a page that does not answer fails instead of hanging.
    async fn checks_page(&self, signed_in: bool) -> String {
        let path = self.rev_path();
        let (status, body) = tokio::time::timeout(Duration::from_secs(60), self.get(&path, signed_in))
            .await
            .expect("the page answers in time");
        assert_eq!(status, StatusCode::OK, "{body}");
        body.replace("&#x2f;", "/")
    }
}

#[tokio::test]
async fn the_revision_page_shows_its_statuses_to_a_member_and_only_name_state_and_time_signed_out() {
    let f = fixture().await;
    f.report(vec![reported("success")]);
    let body = f.checks_page(true).await;
    for text in [
        "1 passed",
        "build/win64",
        "buildbox-7",
        "Jonas#4821",
        r#"href="https://ci.internal.example/41" rel="noopener noreferrer" referrerpolicy="no-referrer""#,
    ] {
        assert!(body.contains(text), "{text} missing: {body}");
    }
    let body = f.checks_page(false).await;
    assert!(body.contains("1 passed") && body.contains("build/win64"), "{body}");
    for secret in ["buildbox-7", "ci.internal.example", "Jonas", "4821"] {
        assert!(!body.contains(secret), "{secret} on the page: {body}");
    }
    let public = format!(
        "/review/public/repositories/{REPO}/revisions/{}/statuses/list",
        f.rev_hex
    );
    assert!(
        f.gateway.calls().iter().any(|c| c.path == public && c.bearer.is_none()),
        "the visitor reads through the public op"
    );
}

#[tokio::test]
async fn a_revision_with_nothing_reported_says_so() {
    let f = fixture().await;
    let body = f.checks_page(true).await;
    assert!(
        body.contains("none reported") && body.contains("No build has reported on this revision."),
        "{body}"
    );
}

#[tokio::test]
async fn a_failed_status_read_shows_no_check_as_passed() {
    let f = fixture().await;
    f.report(vec![reported("success")]);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "review is down".to_string()));
        state.review_status_when = None;
    }
    let body = f.checks_page(true).await;
    assert!(body.contains("Checks are unavailable"), "{body}");
    for text in ["Passed", "1 passed", "build/win64"] {
        assert!(!body.contains(text), "{text} shown: {body}");
    }
}

/// A repository review no longer answers for, with a Lore token still alive: not a gateway without checks.
#[tokio::test]
async fn a_status_read_not_found_for_a_repository_review_no_longer_answers_says_unavailable() {
    let f = fixture().await;
    f.report(vec![reported("success")]);
    f.gateway.state.lock().unwrap().reviews.unreadable = vec![REPO.to_string()];
    let body = f.checks_page(true).await;
    assert!(body.contains("Checks are unavailable"), "{body}");
    assert!(!body.contains("1 passed"), "{body}");
}

#[tokio::test]
async fn a_signed_in_user_without_a_grant_reads_a_public_revisions_checks_publicly() {
    let f = fixture().await;
    {
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&REPO_DENIED[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let mut state = f.gateway.lore.state.lock().unwrap();
        state.public = vec![Repository {
            id: Bytes::from(id),
            name: "public-demo".to_string(),
            default_branch_name: "main".to_string(),
            ..Default::default()
        }];
        state.repositories = Vec::new();
    }
    f._issuer.set_public(&[REPO_DENIED]);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state
            .reviews
            .statuses
            .insert((REPO_DENIED.to_string(), f.rev_hex.clone()), vec![reported("success")]);
        state.reviews.unreadable = vec![REPO_DENIED.to_string()];
    }
    let path = format!("/r/{REPO_DENIED}/rev/{}", f.rev_hex);
    let (status, body) = tokio::time::timeout(Duration::from_secs(60), f.get(&path, true))
        .await
        .expect("the page answers in time");
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = body.replace("&#x2f;", "/");
    assert!(body.contains("1 passed") && body.contains("build/win64"), "{body}");
    for secret in ["buildbox-7", "ci.internal.example", "Jonas", "4821"] {
        assert!(!body.contains(secret), "{secret} on the page: {body}");
    }
    let public = format!(
        "/review/public/repositories/{REPO_DENIED}/revisions/{}/statuses/list",
        f.rev_hex
    );
    assert!(f.gateway.calls().iter().any(|c| c.path == public && c.bearer.is_none()));
}

#[tokio::test]
async fn a_gateway_without_checks_draws_no_checks_panel_on_a_revision() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().reviews.without_checks = true;
    let body = f.checks_page(true).await;
    assert!(!body.contains(r#"aria-label="Checks""#), "{body}");
}

fn encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

fn after_row<'a>(body: &'a str, text: &str) -> &'a str {
    let marker = format!(r#"<td class="c">{text}</td></tr>"#);
    let at = body.find(&marker).unwrap_or_else(|| panic!("no row {text}: {body}")) + marker.len();
    let rest = &body[at..];
    let next = rest.find("<tr").map_or("", |start| &rest[start..]);
    &next[..next.find("</tr>").map_or(next.len(), |end| end + "</tr>".len())]
}

fn above<'a>(body: &'a str, class: &str) -> &'a str {
    let Some(start) = body.find(&format!(r#"<div class="above {class}">"#)) else {
        return "";
    };
    let rest = &body[start + 1..];
    let end = [rest.find(r#"<div class="above "#), rest.find(r#"<table class="dv">"#)]
        .into_iter()
        .flatten()
        .min();
    &body[start..start + 1 + end.unwrap_or(rest.len())]
}

#[tokio::test]
async fn line_file_and_reply_comments_render_and_post_with_303_and_no_mark_viewed() {
    let f = fixture().await;
    let rev_path = f.rev_path();

    let (status, body) = f.get(&rev_path, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("Mark viewed") && !body.contains("/files/viewed"),
        "{body}"
    );
    assert!(!body.contains("Resolve thread"), "{body}");
    assert!(body.contains("Comment on file"), "{body}");
    assert!(body.contains(r#"&line=10&side=new#c">comment</a>"#), "{body}");

    let (status, form_body) = f
        .get(
            &format!("{rev_path}?file={}&line=10&side=new", encoded("src/a.txt")),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{form_body}");
    assert!(
        form_body.contains(&format!(r#"action="{}/comment""#, rev_path.replace('/', "&#x2f;"))),
        "{form_body}"
    );
    assert!(
        form_body.contains(r#"name="line" value="10""#) && form_body.contains(r#"name="side" value="new""#),
        "{form_body}"
    );

    let (status, location, body) = f
        .post_comment(
            &format!(
                "csrf={}&file={}&line=10&side=new&body=Line+note",
                f.csrf,
                encoded("src/a.txt")
            ),
            true,
        )
        .await;
    assert_eq!((status, body.as_str()), (StatusCode::SEE_OTHER, ""));
    let line_location = location.expect("303 Location");
    let line_root_id = line_location
        .strip_prefix(&format!("{rev_path}#c-"))
        .expect("thread anchor")
        .to_string();

    let (status, location, _) = f
        .post_comment(
            &format!(
                "csrf={}&file={}&line=0&side=&body=File+note",
                f.csrf,
                encoded("src/a.txt")
            ),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(location.unwrap().starts_with(&format!("{rev_path}#c-")));

    let (status, location, _) = f
        .post_comment(
            &format!("csrf={}&thread_root={line_root_id}&body=Reply+note", f.csrf),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some(line_location.as_str()));

    let (status, body) = f.get(&rev_path, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(STALE), "{body}");
    let row = after_row(&body, "L10 new");
    assert!(row.contains("Line note") && row.contains("Reply note"), "{row}");
    assert!(row.contains(&format!(r#"id="c-{line_root_id}""#)), "{row}");
    assert!(row.contains(r#"placeholder="Reply""#), "{row}");
    assert!(
        !row.contains("Resolve thread"),
        "revision comments have no resolve button: {row}"
    );
    assert!(above(&body, "file-level").contains("File note"), "{body}");
    assert!(
        !body.contains("Mark viewed") && !body.contains("/files/viewed"),
        "{body}"
    );
}

#[tokio::test]
async fn anonymous_visitors_skip_revision_comments_and_see_no_forms_or_mark_viewed() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.reviews.revision_comments.insert(
            (REPO.to_string(), f.rev_hex.clone()),
            vec![json!({
                "id": "00000000-0000-4000-9000-000000000001",
                "repository": REPO,
                "revision": f.rev_hex,
                "author_id": USER_ID,
                "author_handle": HANDLE,
                "body": "Secret comment",
                "file": "src/a.txt",
                "line": 10,
                "side": "new",
                "thread_root": "",
                "created_at": NOW,
            })],
        );
    }
    let before = f
        .gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/comments/list"))
        .count();

    let (status, body) = f
        .get(
            &format!("{}?file={}&line=10&side=new", f.rev_path(), encoded("src/a.txt")),
            false,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("Secret comment"), "{body}");
    assert!(!body.contains("Comment on file"), "{body}");
    assert!(!body.contains(">comment</a>"), "{body}");
    assert!(!body.contains(r#"id="c""#), "{body}");
    assert!(
        !body.contains("Mark viewed") && !body.contains("/files/viewed"),
        "{body}"
    );
    assert!(!body.contains("Leave a comment on this revision"), "{body}");

    let after = f
        .gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/comments/list"))
        .count();
    assert_eq!(after, before, "anonymous visitors skip revision_comments");
}

#[tokio::test]
async fn missing_or_bad_csrf_on_revision_comment_is_refused_before_any_gateway_call() {
    let f = fixture().await;
    let before = f.gateway.calls().len();

    let (status, location, _) = f.post_comment("file=src/a.txt&line=10&side=new&body=Hi", true).await;
    assert_eq!((status, location), (StatusCode::FORBIDDEN, None));

    let (status, location, _) = f
        .post_comment("csrf=wrong&file=src/a.txt&line=10&side=new&body=Hi", true)
        .await;
    assert_eq!((status, location), (StatusCode::FORBIDDEN, None));

    let (status, _, _) = f.post_comment(&format!("csrf={}&body=Hi", f.csrf), false).await;
    assert!(
        status.is_client_error() || status.is_redirection(),
        "anonymous POST rejected: {status}"
    );

    assert_eq!(
        f.gateway.calls().len(),
        before,
        "no gateway call on CSRF/session refusal"
    );
}

#[tokio::test]
async fn failed_revision_comments_read_marks_page_stale_and_refused_post_rerenders_with_banner() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.review_status_when = Some(|body| body["limit"] == 100 && body.get("state").is_none());
    }
    let (status, stale_body) = f.get(&f.rev_path(), true).await;
    assert_eq!(status, StatusCode::OK, "{stale_body}");
    assert!(
        stale_body.contains(STALE),
        "failed revision_comments marks page stale: {stale_body}"
    );
    assert!(stale_body.contains("L10 new"), "diff still renders: {stale_body}");

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = None;
        state.review_status_when = None;
    }
    let (status, location, body) = f
        .post_comment(
            &format!("csrf={}&file={}&line=10&side=new&body=", f.csrf, encoded("src/a.txt")),
            true,
        )
        .await;
    assert_eq!((status, location), (StatusCode::BAD_REQUEST, None));
    assert!(body.contains("Body must not be empty."), "{body}");
    assert!(body.contains(r#"id="c""#), "inline form remains open: {body}");

    f.gateway.state.lock().unwrap().reviews.unreadable = vec![REPO.to_string()];
    let (status, _, body) = f
        .post_comment(&format!("csrf={}&body=Kept+general", f.csrf), true)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body.contains("This repository or revision could not be found."),
        "{body}"
    );
    assert!(body.contains("Kept general</textarea>"), "{body}");
}
