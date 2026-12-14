//! The Conversation page end to end over the fake issuer, the fake loreserver and the fake gateway: the head, the
//! side panel and the forms each caller may use, threads grouped by their root, comments paged by cursor, each form's
//! success and refusal, a merge request of another or an unreadable repository, and a form without the CSRF token.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::{Address, Branch, BranchPoint, Fragment, Repository};
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{Action, ContentDiffHeader, DiffChange, DiffConflict, NodeType, RevisionDiffResponse};
use lore_wire::urc::model::Revision as ListedRevision;
use serde_json::{json, Value};
use tonic::codegen::Bytes;
use tonic::Code;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::browse_pages::COUNT_BUDGET;
use crate::config;
use crate::fake_gateway::FakeGateway;
use crate::fake_gateway::review::NOW;
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::lore::history::DIFF_CAP;
use crate::merge_box::KIND_CAP;
use crate::pages::size;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

pub(crate) const REPO: &str = "0123456789abcdef0123456789abcdef";
pub(crate) const OTHER: &str = "fedcba9876543210fedcba9876543210";
pub(crate) const BOB: &str = "user-bob-1";
pub(crate) const BOB_HANDLE: &str = "Bob#5678";

pub(crate) struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    pub(crate) session: Arc<Session>,
    cookie: String,
    pub(crate) gateway: FakeGateway,
    pub(crate) lore: FakeLore,
    /// The user's open merge request in `REPO`, Bob its approving reviewer.
    pub(crate) mine: String,
    /// Bob's open merge request in `REPO`.
    theirs: String,
    /// Bob's open merge request in `OTHER`.
    elsewhere: String,
    next_comment: u64,
}

/// The source branch of the user's merge request `mine`; the fake holds no branch of the others.
const MINE: &str = "feature/mine";

/// The 16-byte id of the fake's branch `name`: its bytes, zero-padded.
pub(crate) fn branch_id(name: &str) -> Bytes {
    let mut id = [0u8; 16];
    id[..name.len()].copy_from_slice(name.as_bytes());
    Bytes::copy_from_slice(&id)
}

/// The id review keeps for the fake's branch `name`.
pub(crate) fn branch_hex(name: &str) -> String {
    crate::pages_history::hex(&branch_id(name))
}

fn lore() -> FakeLore {
    let fake = FakeLore::default();
    let mut state = fake.state.lock().unwrap();
    let id: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&REPO[i * 2..i * 2 + 2], 16).unwrap()).collect();
    state.repositories = vec![Repository {
        id: Bytes::from(id),
        name: "game".to_string(),
        default_branch_name: "main".to_string(),
        ..Default::default()
    }];
    state.branches = vec![
        Branch { id: branch_id("main"), name: "main".to_string(), latest: Bytes::from_static(&[1; 32]), ..Default::default() },
        Branch { id: branch_id(MINE), name: MINE.to_string(), latest: Bytes::from_static(&[2; 32]), ..Default::default() },
    ];
    drop(state);
    fake
}

pub(crate) async fn fixture() -> Fixture {
    let fake = lore();
    let issuer = FakeIssuer::start().await;
    let gateway = FakeGateway::over(&fake);
    let (mine, theirs, elsewhere) = {
        let mut state = gateway.state.lock().unwrap();
        let reviews = &mut state.reviews;
        reviews.caller_id = USER_ID.to_string();
        reviews.users = vec![(USER_ID.to_string(), HANDLE.to_string()), (BOB.to_string(), BOB_HANDLE.to_string())];
        let id = |mr: Value| mr["id"].as_str().unwrap().to_string();
        let main = branch_hex("main");
        let mine = id(reviews.add(REPO, &branch_hex(MINE), &main, "Mine open", USER_ID, "open"));
        let theirs = id(reviews.add(REPO, &branch_hex("feature/theirs"), &main, "Theirs open", BOB, "open"));
        let elsewhere = id(reviews.add(OTHER, &branch_hex("feature/else"), &main, "Elsewhere open", BOB, "open"));
        let reviewer = json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": true, "rounds": 1 });
        reviews.reviewers.insert(mine.clone(), vec![reviewer]);
        (mine, theirs, elsewhere)
    };
    let addr = fake.serve(None).await;
    let served = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{served}"));
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login { access_token: issuer.mint_login(), refresh_token: None, expires };
    let cookie = random_token();
    let session = Session::new(USER_ID.to_string(), HANDLE.to_string(), login);
    portal.sessions.insert(cookie.clone(), session.clone(), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture { _issuer: issuer, app, session, cookie, gateway, lore: fake, mine, theirs, elsewhere, next_comment: 0 }
}

/// `text` as the templates' HTML escaping writes it into an attribute.
pub(crate) fn escaped(text: &str) -> String {
    text.replace('/', "&#x2f;")
}

pub(crate) fn encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

impl Fixture {
    /// The status, the Location header if any, and the body of `request`.
    pub(crate) async fn respond(&self, request: axum::http::request::Builder, body: Body) -> (StatusCode, Option<String>, String) {
        let request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        let response = self.app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let location = response.headers().get(header::LOCATION).map(|l| l.to_str().unwrap().to_string());
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, location, String::from_utf8(body.to_vec()).unwrap())
    }

    /// `request`'s status and body; it must answer a page, never a redirect.
    async fn send(&self, request: axum::http::request::Builder, body: Body) -> (StatusCode, String) {
        let (status, location, body) = self.respond(request, body).await;
        assert_eq!(location, None, "a page or a refused form answers the page, never a redirect");
        (status, body)
    }

    pub(crate) async fn page(&self, path: &str) -> (StatusCode, String) {
        self.send(Request::get(path), Body::empty()).await
    }

    /// The status and body of `path` asked without the session's cookie.
    pub(crate) async fn signed_out_page(&self, path: &str) -> (StatusCode, String) {
        let response = self.app.clone().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// Posts `form` with the session's CSRF token to op `op` of merge request `mr` in `REPO`.
    async fn post(&self, mr: &str, op: &str, form: &str) -> (StatusCode, String) {
        self.post_raw(&format!("/r/{REPO}/mr/{mr}/{op}"), &format!("csrf={}&{form}", self.session.csrf)).await
    }

    pub(crate) async fn post_raw(&self, path: &str, form: &str) -> (StatusCode, String) {
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.send(request, Body::from(form.to_string())).await
    }

    /// Posts `form` as `post` does, which must answer 303 with no body, and answers its Location.
    pub(crate) async fn redirect(&self, mr: &str, op: &str, form: &str) -> String {
        let path = format!("/r/{REPO}/mr/{mr}/{op}");
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let form = format!("csrf={}&{form}", self.session.csrf);
        let (status, location, body) = self.respond(request, Body::from(form)).await;
        assert_eq!((status, body.as_str()), (StatusCode::SEE_OTHER, ""), "{op}: a form the op took redirects");
        location.expect("a 303 carries a Location")
    }

    /// Posts `form` as `post` does, which must redirect to `mr`'s page, and answers that page.
    async fn posted(&self, mr: &str, op: &str, form: &str) -> (StatusCode, String) {
        let location = self.redirect(mr, op, form).await;
        assert_eq!(location, self.path(mr), "{op}");
        self.page(&location).await
    }

    pub(crate) fn path(&self, mr: &str) -> String {
        format!("/r/{REPO}/mr/{mr}")
    }

    /// Adds a comment by `author` to `mr` as the fake stores one and answers its id.
    fn comment(&mut self, mr: &str, author: (&str, &str), body: &str, root: &str, resolved: bool) -> String {
        self.next_comment += 1;
        let id = format!("00000000-0000-4000-9000-{:012x}", self.next_comment);
        let comment = json!({
            "id": id, "author_id": author.0, "author_handle": author.1, "body": body, "file": "", "line": 0, "side": "",
            "revision": "", "thread_root": root, "resolved": i64::from(resolved), "created_at": NOW,
        });
        self.gateway.state.lock().unwrap().reviews.comments.entry(mr.to_string()).or_default().push(comment);
        id
    }

    /// The paths of the review calls the gateway took.
    pub(crate) fn review_calls(&self) -> Vec<String> {
        self.gateway.calls().into_iter().map(|c| c.path).filter(|p| p.starts_with("/review/")).collect()
    }

    /// The paths of the review calls a page made itself: [`Fixture::review_calls`] without the shell's counts, the
    /// one-row `review.list` of the user's open merge requests as reviewer or as author.
    fn page_review_calls(&self) -> Vec<String> {
        let calls = self.gateway.calls().into_iter().filter(|c| c.path.starts_with("/review/") && !c.is_shell_count(USER_ID));
        calls.map(|c| c.path).collect()
    }

    /// The bodies of the `review.get` calls.
    fn gets(&self) -> Vec<Value> {
        self.gateway.calls().into_iter().filter(|c| c.path.ends_with("/get")).map(|c| c.body).collect()
    }

    fn merge_request(&self, mr: &str) -> Value {
        self.gateway.state.lock().unwrap().reviews.merge_requests.iter().find(|m| m["id"] == mr).unwrap().clone()
    }
}

fn bob() -> (&'static str, &'static str) {
    (BOB, BOB_HANDLE)
}

fn ann() -> (&'static str, &'static str) {
    (USER_ID, HANDLE)
}

#[tokio::test]
async fn the_page_shows_the_head_the_side_panel_and_the_author_forms() {
    let f = fixture().await;
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for shown in [
        "Mine open",
        r#"<span class="badge info">open</span>"#,
        r#"wants to merge <span class="ref">feature&#x2f;mine</span> into <span class="ref">main</span>"#,
        r#"<a class="mono" href="&#x2f;r&#x2f;0123456789abcdef0123456789abcdef">game</a>"#,
        r#"<span class="rs approved">"#,
        "Bob#5678",
        "1 approval",
        "Conversation <span class=\"count\">0</span>",
    ] {
        assert!(body.contains(shown), "{shown} missing: {body}");
    }
    let mr = escaped(&f.path(&f.mine));
    assert!(body.contains(&format!(r#"action="{mr}/edit""#)), "the author's Edit form: {body}");
    assert!(body.contains(&format!(r#"action="{mr}/reviewers""#)), "the author's reviewers form: {body}");
    assert!(body.contains(&format!(r#"formaction="{mr}/close""#)), "Close: {body}");
    assert!(!body.contains(&format!(r#"action="{mr}/review""#)), "the author does not review: {body}");
    assert!(!body.contains(&format!(r#"action="{mr}/ready""#)), "not a draft: {body}");
}

#[tokio::test]
async fn edit_and_ready_are_hidden_from_a_non_author_who_may_review() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().reviews.merge_requests.iter_mut().find(|m| m["id"] == f.theirs.as_str()).unwrap()["draft"] = json!(1);
    let (status, body) = f.page(&f.path(&f.theirs)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mr = escaped(&f.path(&f.theirs));
    assert!(body.contains(r#"<span class="badge plain">draft</span>"#), "{body}");
    assert!(!body.contains(&format!(r#"action="{mr}/edit""#)), "Edit shown to a non-author: {body}");
    assert!(!body.contains(&format!(r#"action="{mr}/reviewers""#)), "reviewers form shown to a non-author: {body}");
    assert!(!body.contains(&format!(r#"action="{mr}/ready""#)), "Mark ready shown to a non-author: {body}");
    assert!(body.contains(&format!(r#"action="{mr}/review""#)), "a reader reviews: {body}");
    let cancel = format!(r#"<a class="btn" href="{mr}">Cancel</a><button class="btn primary" type="submit">Submit review</button>"#);
    assert!(body.contains(&cancel), "Cancel in the review popover reloads the page: {body}");
    let (_, body) = f.page(&format!("{}?cursor=50", f.path(&f.theirs))).await;
    let cancel = format!(r#"<a class="btn" href="{}">Cancel</a>"#, escaped(&format!("{}?cursor=50", f.path(&f.theirs))));
    assert!(body.contains(&cancel), "Cancel keeps the comment page: {body}");
}

#[tokio::test]
async fn the_details_id_is_mr_and_the_number() {
    let f = fixture().await;
    let number = f.merge_request(&f.mine)["number"].clone();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&format!(r#"<dt>Id</dt><dd class="mono">mr:{number}</dd>"#)), "{body}");
    assert!(!body.contains(r#"<dt>Id</dt><dd class="mono">!"#), "the old !N id is gone: {body}");
}

#[tokio::test]
async fn reviewers_who_have_not_reviewed_are_pending_chips_beside_the_approvals() {
    let f = fixture().await;
    let reviewers = vec![
        json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": true, "rounds": 1 }),
        json!({ "user_id": "carl-id", "handle": "Carl#9012", "state": "requested" }),
    ];
    f.gateway.state.lock().unwrap().reviews.reviewers.insert(f.mine.clone(), reviewers);
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    let row = &shown[..shown.find("No changes requested").unwrap_or_else(|| panic!("{shown}"))];
    assert!(row.contains(r#"<span class="rs approved">"#) && row.contains("Bob#5678</span>"), "{row}");
    let pending = r#"<span class="rs pending"><span class="dot"><svg class="i" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"></circle></svg></span>Carl#9012</span>"#;
    assert!(row.contains(pending), "the pending reviewer's chip in the approvals row: {row}");
    assert!(!body.contains("carl-id"), "a user id is never shown: {body}");
}

#[tokio::test]
async fn an_approval_of_an_older_revision_is_not_counted_and_says_so_with_the_round() {
    let f = fixture().await;
    let reviewers = vec![
        json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": false, "rounds": 2 }),
    ];
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.reviews.reviewers.insert(f.mine.clone(), reviewers);
        // Round 2 is the default limit, which lifts the gate; this test is about the stale approval.
        state.reviews.rules = Some(json!({ "review_required": true, "round_limit": 3, "approvals_required": 1, "override_allowed": true, "revision": 0 }));
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Approved an older revision") && body.contains("round 2"), "{body}");
    assert!(body.contains("Bob#5678 approved an older revision"), "the box lists it apart: {body}");
    assert!(body.contains("0 approvals"), "it is not counted: {body}");
    assert!(!body.contains(r#"<span class="rs approved">"#), "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("Not ready to merge") && !shown.contains("Ready to merge"), "{shown}");
    assert!(!shown.contains("Run with the Lore client"), "no merge commands: {shown}");
    assert!(shown.contains("Ask Bob#5678 to review the new revision."), "{shown}");
}

#[tokio::test]
async fn a_review_of_a_head_the_source_has_left_is_refused_and_records_nothing() {
    let mut f = fixture().await;
    let theirs = f.theirs.clone();
    f.set(&theirs, "source_head", json!("b".repeat(64)));
    let head = "a".repeat(64);
    let form = format!("csrf={}&verdict=approve&body=&head={head}", f.session.csrf);
    let (status, body) = f.post_raw(&format!("/r/{REPO}/mr/{theirs}/review"), &form).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("The merge request moved on; review the new head."), "{body}");
    assert!(f.gateway.state.lock().unwrap().reviews.reviewers.get(&theirs).is_none_or(|r| r.is_empty()), "no review recorded");
}

#[tokio::test]
async fn replies_sit_under_their_root_and_only_an_open_unresolved_thread_takes_one() {
    let mut f = fixture().await;
    let mine = f.mine.clone();
    let root = f.comment(&mine, bob(), "Why <script>x</script>?", "", false);
    f.comment(&mine, ann(), "Because **fog**.", &root, false);
    f.comment(&mine, bob(), "Done here.", "", true);
    let (status, body) = f.page(&f.path(&mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Why &lt;script&gt;x&lt;/script&gt;?"), "a body's HTML is escaped: {body}");
    assert!(body.contains("<strong>fog</strong>"), "a body is markdown: {body}");
    let at = |text: &str| body.find(text).unwrap_or_else(|| panic!("{text} missing: {body}"));
    let (why, fog, resolved, done) = (at("Why"), at("<strong>fog</strong>"), at(r#"<div class="thread resolved""#), at("Done here."));
    assert!(why < fog && fog < resolved && resolved < done, "the reply sits in its root's thread, before the resolved one: {body}");
    assert_eq!(body.matches("Resolve thread").count(), 1, "one unresolved thread: {body}");
    assert!(body.contains(&format!(r#"name="thread_root" value="{root}""#)), "{body}");
}

#[tokio::test]
async fn comments_page_by_cursor_and_a_reply_whose_root_is_earlier_has_no_reply_form() {
    let mut f = fixture().await;
    let mine = f.mine.clone();
    let root = f.comment(&mine, bob(), "first root", "", false);
    for n in 1..=50 {
        f.comment(&mine, ann(), &format!("reply number {n}"), &root, false);
    }
    let (status, body) = f.page(&f.path(&mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(f.gets().last().unwrap(), &json!({ "cursor": "", "limit": 50 }));
    assert!(body.contains(&format!(r#"href="{}?cursor=50">Later comments"#, escaped(&f.path(&mine)))), "{body}");
    assert!(!body.contains("First comments") && !body.contains("reply number 50<"), "{body}");
    let (status, body) = f.page(&format!("{}?cursor=50", f.path(&mine))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(f.gets().last().unwrap(), &json!({ "cursor": "50", "limit": 50 }));
    assert!(body.contains("reply number 50") && !body.contains("first root"), "{body}");
    assert!(body.contains(&format!(r#"href="{}">First comments"#, escaped(&f.path(&mine)))), "{body}");
    assert!(!body.contains("Later comments") && !body.contains("Resolve thread"), "{body}");
}

#[tokio::test]
async fn each_form_succeeds_and_redirects_to_the_page() {
    let mut f = fixture().await;
    let (mine, theirs) = (f.mine.clone(), f.theirs.clone());
    let (status, body) = f.posted(&mine, "comment", "body=Looks+good").await;
    assert_eq!((status, body.contains("Looks good")), (StatusCode::OK, true), "{body}");
    let root = f.comment(&mine, bob(), "a question", "", false);
    let (status, body) = f.posted(&mine, "comment", &format!("thread_root={root}&body=an+answer")).await;
    assert_eq!((status, body.contains("an answer")), (StatusCode::OK, true), "{body}");
    let (status, body) = f.posted(&mine, "resolve", &format!("comment_id={root}&thread_root={root}&body=")).await;
    assert_eq!((status, body.contains(r#"<div class="thread resolved"#)), (StatusCode::OK, true), "{body}");
    let (status, body) = f.posted(&theirs, "review", "verdict=request_changes&body=Fix+the+fog").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"<span class="rs changes">"#) && body.contains("Fix the fog"), "{body}");
    let head = "a".repeat(64);
    let (status, body) = f.posted(&theirs, "review", &format!("verdict=approve&body=&head={head}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = f.gateway.calls().into_iter().rfind(|c| c.path.ends_with("/review")).unwrap();
    assert_eq!(sent.body["head"], json!(head), "the review post carries the page's head");
    assert!(body.contains(&format!(r#"name="head" value="{head}""#)), "the form posts the head: {body}");
    let (status, body) = f.posted(&mine, "reviewers", "reviewers=+Bob%235678+,").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = f.gateway.calls().into_iter().rfind(|c| c.path.ends_with("/reviewers")).unwrap();
    assert_eq!(sent.body, json!({ "reviewers": ["Bob#5678"] }), "handles split and trimmed");
    let (status, body) = f.posted(&mine, "edit", "title=Renamed&description=Now+with+*fog*").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Renamed") && body.contains("<em>fog</em>"), "{body}");
    let (status, body) = f.posted(&mine, "close", "body=").await;
    assert_eq!((status, body.contains(r#"<span class="badge err">closed</span>"#)), (StatusCode::OK, true), "{body}");
    assert!(body.contains("/reopen") && !body.contains("Leave a comment"), "a closed one takes Reopen, no comment: {body}");
    let (status, body) = f.posted(&mine, "reopen", "").await;
    assert_eq!((status, body.contains(r#"<span class="badge info">open</span>"#)), (StatusCode::OK, true), "{body}");
    f.gateway.state.lock().unwrap().reviews.merge_requests.iter_mut().find(|m| m["id"] == mine.as_str()).unwrap()["draft"] = json!(1);
    let (status, body) = f.posted(&mine, "ready", "").await;
    assert_eq!((status, body.contains(r#"<span class="badge info">open</span>"#)), (StatusCode::OK, true), "{body}");
    assert_eq!(f.merge_request(&mine)["draft"], json!(0));
    let location = f.redirect(&mine, "comment", "cursor=50&body=On+a+later+page").await;
    assert_eq!(location, format!("{}?cursor=50", f.path(&mine)), "the cursor the form sent is kept");
    let location = f.redirect(&mine, "comment", "cursor=a%2Fb+c%26d&body=Odd+cursor").await;
    assert_eq!(location, format!("{}?cursor=a%2Fb+c%26d", f.path(&mine)), "the kept cursor is URL-encoded");
}

#[tokio::test]
async fn each_refusal_is_its_banner_over_the_values_sent() {
    let mut f = fixture().await;
    let (mine, theirs) = (f.mine.clone(), f.theirs.clone());
    let cases = [
        (&mine, "comment", "body=".to_string(), StatusCode::BAD_REQUEST, "Body must not be empty."),
        (&mine, "review", "verdict=approve&body=Self+praise".to_string(), StatusCode::BAD_REQUEST, "The author cannot review their own merge request."),
        (&theirs, "edit", "title=Mine+now&description=".to_string(), StatusCode::FORBIDDEN, "Only the author may do that."),
        (&mine, "edit", "title=&description=Kept+text".to_string(), StatusCode::BAD_REQUEST, "Title must be 1 to 200 bytes."),
        (&mine, "reviewers", "reviewers=Nobody%230000".to_string(), StatusCode::BAD_REQUEST, "No user with that reviewer handle."),
        (&mine, "reopen", String::new(), StatusCode::CONFLICT, "Merge request is not closed."),
        (&mine, "resolve", "comment_id=not-a-comment".to_string(), StatusCode::BAD_REQUEST, "No comment with that id in this merge request."),
    ];
    for (mr, op, form, status, banner) in cases {
        let (answered, body) = f.post(mr, op, &form).await;
        assert_eq!(answered, status, "{op}: {body}");
        assert!(body.contains(&format!(r#"<div class="banner err" style="margin-bottom: 12px"><div class="grow">{banner}</div></div>"#)), "{op}: {body}");
        assert_eq!(body.matches(r#"<div class="banner"#).count(), 1, "{op}: one banner");
    }
    let (_, body) = f.post(&mine, "edit", "title=&description=Kept+text").await;
    assert!(body.contains(">Kept text</textarea>") && body.contains(r#"<details class="pop-anchor" open>"#), "{body}");
    let (_, body) = f.post(&mine, "reviewers", "reviewers=Nobody%230000").await;
    assert!(body.contains(r#"value="Nobody#0000""#), "{body}");
    let location = f.redirect(&theirs, "review", "verdict=request_changes&body=Kept+review").await;
    assert_eq!(location, f.path(&theirs), "an accepted review redirects, keeping no text");

    let root = f.comment(&mine, bob(), "a question", "", false);
    f.gateway.state.lock().unwrap().reviews.write_refusal = Some((StatusCode::SERVICE_UNAVAILABLE, ""));
    let (status, body) = f.post(&mine, "comment", "body=Kept+comment").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("Commenting is unavailable right now. Try again later.") && body.contains(">Kept comment</textarea>"), "{body}");
    f.gateway.state.lock().unwrap().reviews.write_refusal = Some((StatusCode::CONFLICT, "merge request is not open"));
    let (status, body) = f.post(&mine, "comment", &format!("thread_root={root}&body=Kept+reply")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("Merge request is not open.") && body.contains(r#"value="Kept reply""#), "{body}");
    f.gateway.state.lock().unwrap().reviews.write_refusal = Some((StatusCode::NOT_FOUND, ""));
    let (status, _) = f.post(&mine, "close", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a NotFound write is the not-found page");
}

#[tokio::test]
async fn a_merge_request_of_another_or_an_unreadable_repository_is_not_found() {
    let f = fixture().await;
    let (status, body) = f.page(&f.path(&f.elsewhere)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a merge request of OTHER under REPO's URL: {body}");
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/{}", f.mine)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a merge request of REPO under OTHER's URL");
    let (status, body) = f.page(&format!("/r/{OTHER}/mr/{}", f.elsewhere)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let crumb = format!(r#"<a class="mono" href="&#x2f;r&#x2f;{OTHER}">{}</a>"#, crate::repository_names::UNKNOWN_REPOSITORY);
    assert!(body.contains(&crumb), "no name: unknown, never the id: {body}");
    f.gateway.state.lock().unwrap().reviews.unreadable = vec![OTHER.to_string()];
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/{}", f.elsewhere)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an unreadable repository's merge request");
    let calls = f.page_review_calls().len();
    let (status, _) = f.page(&format!("/r/not-an-id/mr/{}", f.mine)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = f.post_raw(&format!("/r/not-an-id/mr/{}/comment", f.mine), &format!("csrf={}&body=x", f.session.csrf)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(f.page_review_calls().len(), calls, "a URL naming no repository calls nothing");
    let (status, _) = f.page(&format!("{}?cursor=x", f.path(&encoded("no/such")))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a merge request id that is not one");
    let (status, _) = f.page(&format!("{}?cursor=x", f.path(&f.mine))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a cursor review.get refuses names no page");
    assert_eq!(f.gets().last().unwrap()["cursor"], "x", "review.get took the cursor and refused it");
}

#[tokio::test]
async fn a_form_without_the_csrf_token_is_refused_with_no_call() {
    let f = fixture().await;
    for op in ["comment", "resolve", "review", "close", "reopen", "ready", "reviewers", "edit"] {
        for form in ["body=x", "csrf=wrong&body=x"] {
            let (status, _) = f.post_raw(&format!("{}/{op}", f.path(&f.mine)), form).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{op} {form}");
        }
    }
    assert_eq!(f.review_calls(), Vec::<String>::new());
}

/// The merge box of `body`: the page from the box on.
fn merge_box(body: &str) -> &str {
    let at = body.find(r#"<div class="mbox""#).unwrap_or_else(|| panic!("no merge box: {body}"));
    &body[at..]
}

pub(crate) fn conflict(path: &str) -> RevisionDiffResponse {
    let change = || DiffChange { path: path.to_string(), ..Default::default() };
    RevisionDiffResponse { payload: Some(Payload::Conflict(DiffConflict { change_from: Some(change()), change_to: Some(change()) })) }
}

/// A conflict whose `from` half lies in the linked repository at stream index 1: the diff hides it.
pub(crate) fn linked_conflict(path: &str) -> RevisionDiffResponse {
    let change = |index| DiffChange { path: path.to_string(), link_repository_index: index, ..Default::default() };
    RevisionDiffResponse { payload: Some(Payload::Conflict(DiffConflict { change_from: Some(change(1)), change_to: Some(change(0)) })) }
}

pub(crate) fn change(path: &str) -> RevisionDiffResponse {
    RevisionDiffResponse { payload: Some(Payload::Change(DiffChange { path: path.to_string(), ..Default::default() })) }
}

fn lock(path: &str, owner: (&str, &str)) -> Value {
    json!({ "branch": MINE, "path": path, "owner_id": owner.0, "owner_handle": owner.1, "locked_at": NOW })
}

impl Fixture {
    pub(crate) fn set(&self, mr: &str, field: &str, value: Value) {
        let mut state = self.gateway.state.lock().unwrap();
        state.reviews.merge_requests.iter_mut().find(|m| m["id"] == mr).unwrap()[field] = value;
    }

    fn lore_calls(&self) -> Vec<&'static str> {
        self.lore.seen().into_iter().map(|seen| seen.method).collect()
    }

    fn lock_calls(&self) -> Vec<Value> {
        self.gateway.calls().into_iter().filter(|c| c.path.ends_with("/locks/list")).map(|c| c.body).collect()
    }
}

#[tokio::test]
async fn an_open_merge_request_with_a_whole_diff_and_no_conflicts_is_ready_with_the_merge_commands() {
    let f = fixture().await;
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        "Ready to merge",
        r#"No conflicts with <span class="ref">main</span>"#,
        "1 approval",
        "No changes requested",
        "No changed files locked by others",
        "Run with the Lore client",
        "<pre>lore branch switch -- main\nlore sync\nlore branch merge --message &quot;Merge feature&#x2f;mine: Mine open&quot; -- feature&#x2f;mine\nlore push</pre>",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(f.lore_calls().contains(&"RevisionDiff"), "the box reads the diff: {:?}", f.lore_calls());
    let locks = f.lock_calls();
    assert_eq!(locks.len(), 1, "one lorehub.locks page: {locks:?}");
    assert_eq!(locks[0]["branch"], "feature/mine", "the locks of the source branch");
}

#[tokio::test]
async fn conflicts_are_listed_by_path_with_the_commands_that_bring_the_target_in() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff =
        vec![change("Docs/readme.md"), conflict("Content/Maps/A.umap"), conflict("Source/<b>.cpp"), conflict("Content/Maps/A.umap")];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        r#"Conflicts with <span class="ref">main</span>"#,
        "2 files have conflicts",
        "2 files changed on both sides. Bring",
        r#"<li><span class="mono">Content&#x2f;Maps&#x2f;A.umap</span></li><li><span class="mono">Source&#x2f;&lt;b&gt;.cpp</span></li></ul>"#,
        "<pre>lore branch switch -- feature&#x2f;mine\nlore branch merge -- main\n<span class=\"note\">resolve the conflicts</span>\nlore commit &quot;Merge main&quot;\nlore push</pre>",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("Ready to merge") && !shown.contains("No conflicts"), "{shown}");
    assert!(!body.contains(crate::browse_pages::tests::STALE), "a full read is not partial: {body}");
}

#[tokio::test]
async fn a_cut_diff_is_unknown_never_clean() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| change(&format!("file{i}"))).collect();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("Mergeability unknown"), "{shown}");
    assert!(shown.contains("Conflicts unknown: the comparison has more than 1,000 changes"), "{shown}");
    assert!(!shown.contains("Ready to merge") && !shown.contains("No conflicts"), "a cut diff shown as clean: {shown}");
}

#[tokio::test]
async fn a_failed_diff_is_unknown_and_the_page_still_renders() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().refuse = Some(Code::Internal);
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("Mergeability unknown"), "{shown}");
    assert!(shown.contains("Conflicts unknown: the comparison could not be read right now"), "{shown}");
    assert!(!shown.contains("Ready to merge") && !shown.contains("No conflicts"), "a failed diff shown as clean: {shown}");
}

#[tokio::test]
async fn a_draft_shows_draft_and_no_merge_commands() {
    let f = fixture().await;
    f.set(&f.mine, "draft", json!(1));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains(r#"<div class="mbox-title">Draft</div>"#), "{shown}");
    assert!(shown.contains("No conflicts with"), "the checks still run: {shown}");
    assert!(!shown.contains("Run with the Lore client") && !shown.contains("Ready to merge"), "{shown}");
}

#[tokio::test]
async fn a_merged_merge_request_names_its_merger_and_links_the_merged_revision_and_reads_nothing_more() {
    let f = fixture().await;
    f.set(&f.mine, "state", json!("merged"));
    f.set(&f.mine, "merged_at", json!(NOW));
    f.set(&f.mine, "merged_by_handle", json!(BOB_HANDLE));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    let revision = escaped(&format!("/r/{REPO}/rev/{}", "a".repeat(64)));
    for text in [
        format!(r#"Merged by Bob#5678 in <a class="mono" href="{revision}">rev:aaaaaaa</a>"#),
        format!(r#"<a class="btn sm" href="{revision}">View merged revision</a>"#),
        r#"Detected from the push to <span class="ref">main</span>"#.to_string(),
    ] {
        assert!(shown.contains(&text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("Run with the Lore client") && !shown.contains("mbox-checks"), "{shown}");
    let diffs = f.lore_calls().into_iter().filter(|method| *method == "RevisionDiff").count();
    assert_eq!(diffs, 1, "a merged request reads the files diff of its counts, never the merge diff: {:?}", f.lore_calls());
    assert!(f.lore.state.lock().unwrap().content_diff_requests.is_empty(), "no conflict kinds without the merge diff");
    assert!(f.lock_calls().is_empty(), "a merged request reads no locks");
}

#[tokio::test]
async fn a_merged_merge_request_with_no_merger_names_no_one() {
    let f = fixture().await;
    f.set(&f.mine, "state", json!("merged"));
    f.set(&f.mine, "merged_at", json!(NOW));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains(r#"<div class="mbox-title">Merged in <a class="mono""#), "{shown}");
    assert!(!shown.contains("Merged by"), "{shown}");
}

#[tokio::test]
async fn a_closed_merge_request_names_its_closer_and_offers_reopen_in_the_box() {
    let f = fixture().await;
    f.set(&f.theirs, "state", json!("closed"));
    f.set(&f.theirs, "closed_at", json!(NOW));
    f.set(&f.theirs, "closed_by_handle", json!(BOB_HANDLE));
    let (status, body) = f.page(&f.path(&f.theirs)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("Closed without merging"), "{shown}");
    assert!(shown.contains("Closed by Bob#5678 "), "{shown}");
    let action = format!(r#"<form class="mbox-foot" method="post" action="{}/reopen">"#, escaped(&f.path(&f.theirs)));
    assert!(shown.contains(&action), "Reopen in the box: {shown}");
    assert_eq!(body.matches("Reopen merge request").count(), 1, "one Reopen: {body}");
    assert!(!shown.contains("Run with the Lore client"), "{shown}");
    assert!(!shown.contains("still exists"), "a source branch not read is never said to exist: {shown}");
    let diffs = f.lore_calls().into_iter().filter(|method| *method == "RevisionDiff").count();
    assert_eq!(diffs, 1, "a closed request reads the files diff of its counts, never the merge diff: {:?}", f.lore_calls());
    assert!(f.lock_calls().is_empty(), "a closed request reads no locks");
}

#[tokio::test]
async fn a_closed_merge_request_whose_source_branch_was_read_says_it_still_exists() {
    let f = fixture().await;
    f.set(&f.mine, "state", json!("closed"));
    f.set(&f.mine, "closed_at", json!(NOW));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains(r#"The source branch <span class="ref">feature&#x2f;mine</span> still exists."#), "{shown}");
}

#[tokio::test]
async fn the_locks_other_users_hold_on_the_source_branch_are_listed_by_handle_then_the_viewers_own_split_in_the_check() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().locks =
        vec![lock("Content/Mine.umap", ann()), lock("/Content/Theirs.umap", bob()), lock("Content/Elsewhere.umap", bob())];
    f.lore.state.lock().unwrap().diff = vec![change("Content/Mine.umap"), change("Content/Theirs.umap")];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        "Files are locked by others",
        "Bob#5678 holds a lock on a changed file. Ask them to release it; the merge push may wait on the lock.",
        "1 changed file locked by others, 1 by you<",
        "Content&#x2f;Theirs.umap",
        "Bob#5678",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("Others hold locks on"), "the unnamed detail is gone when a holder is named: {shown}");
    let side = &body[body.find(r#"<div class="k">Locks in this merge request</div>"#).unwrap_or_else(|| panic!("no locks sidebar: {body}"))..];
    let side = &side[..side.find(r#"<div class="side-sec"><div class="k">Details"#).unwrap()];
    assert!(side.contains(r#"<span class="grow mono small">&#x2f;Content&#x2f;Theirs.umap</span><span class="dim small">Bob#5678 · "#), "{side}");
    let you = r#"color: var(--accent)"><rect x="5" y="11" width="14" height="10" rx="2"></rect><path d="M8 11V7a4 4 0 0 1 8 0v4"></path></svg><span class="grow mono small">Content&#x2f;Mine.umap</span><span class="dim small">you</span>"#;
    assert!(side.contains(you), "the viewer's own lock on a changed file is a \"you\" row: {side}");
    assert!(!side.contains("Elsewhere.umap"), "{side}");
    let in_box = &shown[..shown.find(r#"<div class="panel" style="align-self: start">"#).unwrap()];
    let list = &in_box[in_box.find(r#"<ul class="mbox-files">"#).unwrap_or_else(|| panic!("no lock rows: {in_box}"))..];
    let (theirs, own) = (list.find("Theirs.umap").unwrap(), list.find("Mine.umap").unwrap_or_else(|| panic!("no own row: {list}")));
    assert!(theirs < own, "the viewer's own lock is listed after the others': {list}");
    assert!(!shown.contains("Elsewhere.umap"), "a lock on a path the merge does not change does not hold it: {shown}");
    assert!(!body.contains(BOB), "a user id is never shown: {body}");
}

#[tokio::test]
async fn unavailable_locks_are_a_notice_in_the_box_and_the_page_still_renders() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "no loreserver".to_string()));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("The locks on the source branch could not be read right now."), "{shown}");
    assert!(!shown.contains("locked by others"), "unread locks shown as none: {shown}");
    assert!(shown.contains("No conflicts with"), "the rest of the box still shows: {shown}");
}

#[tokio::test]
async fn with_the_diff_unread_every_lock_others_hold_on_the_branch_counts_and_the_box_says_so() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().locks = vec![lock("Content/Theirs.umap", bob()), lock("Content/Elsewhere.umap", bob())];
    f.set(&f.mine, "source_head", json!("not hex"));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        "2 files locked by others on the branch; the changed files could not be read",
        "Theirs.umap",
        "Elsewhere.umap",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!body.contains("Locks in this merge request"), "the whole branch's locks are not this merge request's: {body}");
}

#[tokio::test]
async fn with_the_diff_unread_and_no_lock_others_hold_the_box_says_no_files_locked_by_others() {
    let f = fixture().await;
    f.set(&f.mine, "source_head", json!("not hex"));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("No files locked by others<"), "{shown}");
    assert!(!shown.contains("No changed files locked by others"), "the whole branch is not the changed files: {shown}");
    assert!(!body.contains("Locks in this merge request"), "no lock rows, no sidebar section: {body}");
}

#[tokio::test]
async fn a_page_of_only_the_viewers_own_locks_with_more_behind_it_still_warns() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.page = 2;
        state.locks = (0..3).map(|i| lock(&format!("Content/Mine{i}.umap"), ann())).collect();
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        "Files are locked by others",
        r#"Others hold locks on <span class="ref">feature&#x2f;mine</span>; the merge push may wait on them."#,
        "0 changed files locked by others; the branch holds more than the 100 locks read",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("Mine0.umap") && !shown.contains("Ready to merge"), "{shown}");
}

#[tokio::test]
async fn a_conflict_hidden_in_linked_content_is_never_clean() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![change("Docs/readme.md"), linked_conflict("Linked/Maps/B.umap")];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [r#"Conflicts with <span class="ref">main</span>"#, "1 conflict in linked content"] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("No conflicts") && !shown.contains("Ready to merge"), "a hidden conflict shown as clean: {shown}");
    assert!(!shown.contains("Linked&#x2f;Maps"), "linked content is never shown: {shown}");
}

#[tokio::test]
async fn changes_requested_heads_the_box_with_no_merge_commands() {
    let f = fixture().await;
    let reviewer = json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "changes_requested", "current": true, "rounds": 1 });
    f.gateway.state.lock().unwrap().reviews.reviewers.insert(f.mine.clone(), vec![reviewer]);
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        r#"<div class="mbox-title">Changes requested</div>"#,
        "Bob#5678 requested changes.",
        r#"<div class="mbox-foot"><span class="dim small">Push a fix and ask Bob#5678 to review again.</span></div>"#,
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("Run with the Lore client") && !shown.contains("Ready to merge"), "{shown}");
}

#[tokio::test]
async fn each_branch_follows_the_double_dash_and_one_named_like_a_merge_subcommand_prints_a_note() {
    let f = fixture().await;
    f.rename_source("Resolve");
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    let merge = "lore branch merge --message &quot;Merge Resolve: Mine open&quot; -- Resolve\n";
    assert!(shown.contains(merge), "{merge} missing: {shown}");

    f.rename_source("resolve");
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    let note = "A branch is named like a Lore client subcommand: write these commands by hand.";
    assert!(shown.contains(note), "{note} missing: {shown}");
    assert!(!shown.contains("lore branch"), "{shown}");
}

#[tokio::test]
async fn a_branch_name_no_shell_reads_safely_prints_a_note_in_place_of_the_commands() {
    for name in ["--dry-run", "a&calc", "a'b"] {
        let f = fixture().await;
        f.rename_source(name);
        let (status, body) = f.page(&f.path(&f.mine)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = merge_box(&body);
        assert!(shown.contains(r#"<pre><span class="note">Quote the branch names for your shell.</span></pre>"#), "{name}: {shown}");
        assert!(!shown.contains("lore branch"), "{name}: {shown}");
    }
}

#[tokio::test]
async fn the_head_the_merge_box_and_the_revisions_name_the_branches_read_by_id_never_the_id() {
    let f = fixture().await;
    let approval = json!({ "user_id": USER_ID, "handle": HANDLE, "state": "approved", "current": true, "rounds": 1 });
    f.gateway.state.lock().unwrap().reviews.reviewers.insert(f.theirs.clone(), vec![approval]);
    let ids = [branch_hex(MINE), branch_hex("main")];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&escaped(MINE)), "{body}");
    assert!(merge_box(&body).contains("lore branch switch -- main"), "{body}");
    assert!(ids.iter().all(|id| !body.contains(id.as_str())), "{body}");
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&escaped(MINE)), "{body}");
    assert!(ids.iter().all(|id| !body.contains(id.as_str())), "{body}");

    let (status, body) = f.page(&f.path(&f.theirs)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("unknown branch") && !body.contains(&branch_hex("feature/theirs")), "{body}");
    assert!(merge_box(&body).contains("The branches could not be read right now."), "{body}");
}

/// The signature of revision `n` of the test graph.
pub(crate) fn sig(n: u8) -> Bytes {
    Bytes::from(vec![n; 32])
}

pub(crate) fn sig_hex(n: u8) -> String {
    crate::pages_history::hex(&sig(n))
}

impl Fixture {
    /// Revisions `from..=to` in the fake's graph, each the first parent of the next, `from` with no parent.
    pub(crate) fn chain(&self, from: u8, to: u8) {
        let mut state = self.lore.state.lock().unwrap();
        for n in from..=to {
            let revision = ListedRevision {
                id: sig(n),
                commit_message: format!("Change {n}\nmore text"),
                created_by: BOB_HANDLE.to_string(),
                number: u64::from(n),
                parent_self: (n > from).then(|| sig(n - 1)),
                ..Default::default()
            };
            state.graph.insert(sig(n).to_vec(), revision);
        }
    }

    /// `mine`'s source branch, its head at revision `head`, forked from the branch `parent` at revision `fork`.
    pub(crate) fn source(&self, head: u8, fork: Option<(&str, u8)>) {
        let stack = fork.map(|(parent, at)| BranchPoint { branch_id: branch_id(parent), revision_signature: sig(at) });
        let mut lore = self.lore.state.lock().unwrap();
        lore.branches.retain(|branch| branch.id != branch_id(MINE));
        lore.branches.push(Branch {
            id: branch_id(MINE),
            name: MINE.to_string(),
            latest: sig(head),
            stack: stack.into_iter().collect(),
            ..Default::default()
        });
        let mut state = self.gateway.state.lock().unwrap();
        let mr = state.reviews.merge_requests.iter_mut().find(|m| m["id"] == self.mine.as_str()).unwrap();
        mr["source_head"] = json!(sig_hex(head));
    }

    /// Renames `mine`'s source branch in the fake; review keeps its id.
    fn rename_source(&self, name: &str) {
        let mut lore = self.lore.state.lock().unwrap();
        lore.branches.iter_mut().find(|branch| branch.id == branch_id(MINE)).unwrap().name = name.to_string();
    }

    async fn revisions(&self) -> (StatusCode, String) {
        self.page(&format!("{}/revisions", self.path(&self.mine))).await
    }

    /// The number the fake gave merge request `id`.
    pub(crate) fn number_of(&self, id: &str) -> i64 {
        let state = self.gateway.state.lock().unwrap();
        state.reviews.merge_requests.iter().find(|m| m["id"] == id).expect("no such merge request")["number"].as_i64().unwrap()
    }
}

/// The crumb and the header of a merge request sub-page, each showing `!number`.
pub(crate) fn assert_numbered(body: &str, title: &str, number: i64) {
    let crumb = format!(r#"">!{number}</a><span class="sep">/</span>"#);
    assert!(body.contains(&crumb), "the crumb {crumb} missing: {body}");
    let header = format!(r#"{title} <span class="mr-id" style="font-size: 16px">!{number}</span></h1>"#);
    assert!(body.contains(&header), "the header {header} missing: {body}");
}

impl Fixture {
    /// Every revision of the fake's graph authored by the user `BOB`; `lorehub.users` names him `BOB_HANDLE` when
    /// `named`, else leaves him out.
    pub(crate) fn authored_by_bob(&self, named: bool) {
        for revision in self.lore.state.lock().unwrap().graph.values_mut() {
            revision.created_by = BOB.to_string();
        }
        if named {
            self.gateway.state.lock().unwrap().users =
                vec![json!({ "id": BOB, "handle": BOB_HANDLE, "display_name": "Bob" })];
        }
    }

    /// The `lorehub.users` calls the gateway took: each has to ask for `BOB` alone, with the session's token.
    pub(crate) fn users_calls(&self) -> usize {
        let calls: Vec<_> =
            self.gateway.calls().into_iter().filter(|c| c.path == format!("/lorehub/repositories/{REPO}/users")).collect();
        for call in &calls {
            assert_eq!(call.body, json!({ "ids": [BOB] }), "the page's distinct ids");
            assert!(call.bearer.as_deref().is_some_and(|b| b.starts_with("Bearer ")), "the session's token");
        }
        calls.len()
    }
}

/// The tab bar of a merge request page.
pub(crate) fn tabs(body: &str) -> &str {
    let start = body.find(r#"<div class="tabs""#).expect("the page has its tabs");
    &body[start..start + body[start..].find("</div>").unwrap()]
}

#[tokio::test]
async fn revisions_are_listed_newest_first_back_to_the_fork_point_each_linking_its_revision() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let links: Vec<usize> = (3..=5u8)
        .rev()
        .map(|n| {
            let link = format!(r#"href="{}&#x2f;rev&#x2f;{}">Change {n}</a>"#, escaped(&format!("/r/{REPO}")), sig_hex(n));
            body.find(&link).unwrap_or_else(|| panic!("revision {n} links its page: {body}"))
        })
        .collect();
    assert!(links.windows(2).all(|w| w[0] < w[1]), "newest first: {links:?}");
    assert!(!body.contains(">Change 2</a>"), "the fork point is the target's revision, not listed: {body}");
    assert!(body.contains("<b>3 revisions</b>") && !body.contains("fork point unknown"), "{body}");
    assert_numbered(&body, "Mine open", f.number_of(&f.mine));
    let walked = f.lore.state.lock().unwrap().histories.clone();
    assert_eq!(walked.len(), 1, "one history read");
    assert_eq!((walked[0].source.clone(), walked[0].target.clone()), (Some(sig(5)), Some(sig(2))));
}

#[tokio::test]
async fn each_revisions_author_is_named_by_one_lore_users_call_else_shown_as_unknown_user() {
    for (named, failing) in [(true, false), (false, false), (false, true)] {
        let f = fixture().await;
        f.chain(2, 5);
        f.source(5, Some(("main", 2)));
        f.authored_by_bob(named);
        if failing {
            f.gateway.state.lock().unwrap().users_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        }
        let (status, body) = f.revisions().await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = if named { BOB_HANDLE } else { crate::views::UNKNOWN_USER };
        let rows = &body[body.find(">Change 5</a>").expect("the revision rows")..];
        assert!(rows.contains(shown) && !rows.contains(&BOB[..8]), "{named} {failing}: {rows}");
        assert_eq!(body.contains(crate::browse_pages::tests::STALE), failing, "only a failed lorehub.users call marks the page: {named}: {body}");
        assert_eq!(f.users_calls(), 1, "one lorehub.users call for the page");
    }
}

#[tokio::test]
async fn a_walk_with_more_counts_its_page_with_a_plus() {
    let f = fixture().await;
    f.chain(2, 150);
    f.source(150, Some(("main", 2)));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<b>100+ revisions</b>"), "{body}");
}

#[tokio::test]
async fn a_source_forked_from_another_branch_or_from_none_is_listed_from_its_head_with_the_fork_point_unknown() {
    for fork in [Some(("other", 2)), None] {
        let f = fixture().await;
        f.chain(2, 4);
        f.source(4, fork);
        let (status, body) = f.revisions().await;
        assert_eq!(status, StatusCode::OK, "{fork:?}: {body}");
        assert!(body.contains("fork point unknown"), "{fork:?}: {body}");
        assert!(body.contains(">Change 4</a>") && body.contains(">Change 3</a>"), "{fork:?}: {body}");
        let walked = f.lore.state.lock().unwrap().histories.clone();
        assert_eq!(walked.len(), 1, "{fork:?}: one history read");
        assert_eq!(walked[0].source, Some(sig(4)), "{fork:?}: from the source head");
        assert_eq!(walked[0].target, None, "{fork:?}: no target");
    }
}

#[tokio::test]
async fn a_history_that_cannot_be_read_is_a_notice_never_no_revisions() {
    let f = fixture().await;
    // The head is in no graph: the branches read, the walk fails.
    f.source(9, Some(("main", 2)));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The revisions could not be read right now"), "{body}");
    assert!(!body.contains("No revisions") && !body.contains("revisions</b>"), "a failure shown as a list: {body}");
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().refuse = Some(Code::Internal);
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The revisions could not be read right now"), "{body}");
}

#[tokio::test]
async fn the_revisions_of_an_unreadable_or_unnamed_repository_are_not_found() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().reviews.unreadable = vec![REPO.to_string()];
    let (status, _) = f.revisions().await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an unreadable repository");
    let (status, _) = f.page(&format!("/r/not-an-id/mr/{}/revisions", f.mine)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a URL naming no repository");
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/{}/revisions", f.mine)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a merge request of REPO under OTHER's URL");
}

#[tokio::test]
async fn both_pages_show_the_tabs_with_their_own_on() {
    let f = fixture().await;
    f.chain(2, 3);
    f.source(3, Some(("main", 2)));
    let href = escaped(&f.path(&f.mine));
    let (_, conversation) = f.page(&f.path(&f.mine)).await;
    let (_, revisions) = f.revisions().await;
    for (page, on) in [(&conversation, "Conversation"), (&revisions, "Revisions")] {
        let tabs = tabs(page);
        // Both pages count the files and the revisions.
        let (files, revisions) = (r#"Files changed <span class="count">0</span></a>"#, r#"Revisions <span class="count">1</span></a>"#);
        assert!(tabs.contains(&format!(r#"href="{href}/files">{files}"#)), "{on}: {tabs}");
        let conversation_on = tabs.contains(&format!(r#"<a class="tab on" href="{href}">Conversation"#));
        let revisions_on = tabs.contains(&format!(r#"<a class="tab on" href="{href}/revisions">{revisions}"#));
        assert_eq!((conversation_on, revisions_on), (on == "Conversation", on == "Revisions"), "{on}: {tabs}");
        let revisions_off = tabs.contains(&format!(r#"<a class="tab" href="{href}/revisions">{revisions}"#));
        assert!(revisions_on || revisions_off, "{on}: the revisions tab with its label: {tabs}");
    }
    assert!(conversation.contains("wants to merge 1 revision from"), "one revision, singular: {conversation}");
    assert!(revisions.contains("wants to merge 1 revision from"), "one revision, singular: {revisions}");
}

#[tokio::test]
async fn the_revisions_page_leaves_out_a_files_count_it_could_not_read_and_a_revision_count_without_a_fork_point() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().refuse_method = Some(("RevisionDiff", Code::Unavailable));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tabs = tabs(&body);
    assert!(tabs.contains("/files\">Files changed</a>"), "no files count: {tabs}");
    assert!(tabs.contains(r#"Revisions <span class="count">3</span></a>"#), "the revisions are still counted: {tabs}");
    assert!(body.contains("wants to merge 3 revisions from"), "{body}");
    assert!(body.contains(crate::browse_pages::tests::STALE), "a files count left out is partial: {body}");

    f.lore.state.lock().unwrap().refuse_method = None;
    f.source(5, None);
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let bar = self::tabs(&body);
    assert!(bar.contains(r#"Files changed <span class="count">0</span></a>"#), "{bar}");
    assert!(bar.contains("/revisions\">Revisions</a>"), "no fork point, no revision count: {bar}");
    assert!(body.contains(r#"wants to merge <span class="ref">feature&#x2f;mine</span>"#), "{body}");
    assert!(!body.contains(crate::browse_pages::tests::STALE), "no fork point is an answer: {body}");
}

/// The address of the test content under the hash `n`.
fn address(n: u8) -> Address {
    Address { hash: Bytes::from(vec![n; 2]), context: Bytes::new() }
}

/// A file at `path` changed by `action`, its sides the blobs under the hashes `from` and `to`.
fn file_change(path: &str, action: Action, from: Option<u8>, to: Option<u8>) -> RevisionDiffResponse {
    let change = DiffChange {
        path: path.to_string(),
        action: action as i32,
        node_type: NodeType::File as i32,
        content_from: from.map(address),
        content_to: to.map(address),
        ..Default::default()
    };
    RevisionDiffResponse { payload: Some(Payload::Change(change)) }
}

/// A conflict on the file `path`: both sides changed the ancestor's content `base`, the target's to `base + 1`, the
/// source's to `base + 2`, the hash the fake answers `ContentDiff` by.
fn file_conflict(path: &str, base: u8) -> RevisionDiffResponse {
    let half = |to: u8| DiffChange {
        path: path.to_string(),
        action: Action::Keep as i32,
        node_type: NodeType::File as i32,
        content_from: Some(address(base)),
        content_to: Some(address(to)),
        ..Default::default()
    };
    let conflict = DiffConflict { change_from: Some(half(base + 1)), change_to: Some(half(base + 2)) };
    RevisionDiffResponse { payload: Some(Payload::Conflict(conflict)) }
}

impl Fixture {
    /// `ContentDiff`'s header for the conflict `file_conflict(_, base)`.
    fn content_diff(&self, base: u8, header: ContentDiffHeader) {
        self.lore.state.lock().unwrap().content_diffs.insert(vec![base + 2; 2], header);
    }
}

/// The side panel's Details list of `body`.
fn details(body: &str) -> &str {
    let start = body.find(r#"<div class="k">Details</div>"#).expect("the page has its Details");
    &body[start..start + body[start..].find("</dl>").unwrap()]
}

#[tokio::test]
async fn the_head_the_tabs_and_details_count_the_revisions_back_to_the_fork_point_and_the_changed_files() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().diff =
        vec![file_change("Config/A.ini", Action::Add, None, Some(0x31)), file_change("Config/B.ini", Action::Delete, Some(0x32), None)];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"wants to merge 3 revisions from <span class="ref">feature&#x2f;mine</span>"#), "{body}");
    let tabs = tabs(&body);
    assert!(tabs.contains(r#"Files changed <span class="count">2</span></a>"#), "{tabs}");
    assert!(tabs.contains(r#"Revisions <span class="count">3</span></a>"#), "{tabs}");
    let details = details(&body);
    assert!(details.contains("<dt>Revisions</dt><dd>3</dd>"), "{details}");
    assert!(!details.contains("<dt>Binary</dt>"), "no asset file read, no binary line: {details}");
    let walked = f.lore.state.lock().unwrap().histories.clone();
    assert_eq!(walked.len(), 1, "one history read");
    assert_eq!((walked[0].source.clone(), walked[0].target.clone()), (Some(sig(5)), Some(sig(2))));
}

#[tokio::test]
async fn a_source_with_no_fork_point_counts_its_files_and_not_its_revisions() {
    let f = fixture().await;
    f.chain(2, 4);
    f.source(4, None);
    f.lore.state.lock().unwrap().diff = vec![file_change("Config/A.ini", Action::Add, None, Some(0x31))];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"wants to merge <span class="ref">feature&#x2f;mine</span>"#), "no count, no number: {body}");
    let tabs = tabs(&body);
    assert!(tabs.contains(r#"Files changed <span class="count">1</span></a>"#), "{tabs}");
    assert!(tabs.contains("/revisions\">Revisions</a>"), "{tabs}");
    assert!(!details(&body).contains("<dt>Revisions</dt>"), "{body}");
    assert!(f.lore.state.lock().unwrap().histories.is_empty(), "no fork point, no walk");
}

#[tokio::test]
async fn more_than_a_history_page_of_revisions_counts_with_a_plus() {
    let f = fixture().await;
    f.chain(2, 150);
    f.source(150, Some(("main", 2)));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("wants to merge 100+ revisions from"), "{body}");
    assert!(tabs(&body).contains(r#"Revisions <span class="count">100+</span></a>"#), "{body}");
    assert!(details(&body).contains("<dt>Revisions</dt><dd>100+</dd>"), "{body}");
}

#[tokio::test]
async fn a_revision_walk_past_the_count_budget_is_left_out_and_the_page_renders() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().late_history = Some((sig(5).to_vec(), COUNT_BUDGET * 5));
    let started = Instant::now();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(started.elapsed() < COUNT_BUDGET * 4, "the page waits for the budget, not the walk");
    assert!(body.contains(r#"wants to merge <span class="ref">feature&#x2f;mine</span>"#), "{body}");
    assert!(!details(&body).contains("<dt>Revisions</dt>"), "{body}");
    let tabs = tabs(&body);
    assert!(tabs.contains("/revisions\">Revisions</a>"), "{tabs}");
    assert!(tabs.contains(r#"Files changed <span class="count">0</span></a>"#), "the files are counted in time: {tabs}");
}

#[tokio::test]
async fn a_files_diff_past_its_cap_counts_with_a_plus() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = (0..=DIFF_CAP).map(|i| change(&format!("file{i}"))).collect();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(tabs(&body).contains(r#"Files changed <span class="count">1,000+</span></a>"#), "{body}");
}

#[tokio::test]
async fn details_sum_what_the_asset_files_grew_and_shrank_by() {
    let f = fixture().await;
    for (n, len) in [(0xa1, 2_048), (0xa2, 5_000), (0xa3, 3_000), (0xa4, 1_000), (0xa5, 700)] {
        f.binary_blob(n, len);
    }
    f.lore.state.lock().unwrap().diff = vec![
        file_change("Content/A.umap", Action::Keep, Some(0xa1), Some(0xa2)),
        file_change("Content/B.uasset", Action::Add, None, Some(0xa3)),
        file_change("Content/C.uasset", Action::Delete, Some(0xa4), None),
        file_change("Content/D.uasset", Action::Keep, Some(0xa4), Some(0xa5)),
    ];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let line = format!(
        r#"<dt>Binary</dt><dd class="chg"><span class="a">+{}</span> <span class="d">−{}</span></dd>"#,
        size(2_952 + 3_000),
        size(1_000 + 300)
    );
    let details = details(&body);
    assert!(details.contains(&line), "{line} missing: {details}");
    assert!(tabs(&body).contains(r#"Files changed <span class="count">4</span></a>"#), "{body}");
}

#[tokio::test]
async fn a_refused_files_diff_leaves_the_files_count_and_the_binary_line_out_and_the_page_renders() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.binary_blob(0xa1, 2_048);
    f.lore.state.lock().unwrap().diff = vec![file_change("Content/B.uasset", Action::Add, None, Some(0xa1))];
    f.lore.state.lock().unwrap().refuse_method = Some(("RevisionDiff", Code::Unavailable));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tabs = tabs(&body);
    assert!(tabs.contains("/files\">Files changed</a>"), "no files count: {tabs}");
    assert!(tabs.contains(r#"Revisions <span class="count">3</span></a>"#), "the revisions are still counted: {tabs}");
    assert!(!details(&body).contains("<dt>Binary</dt>"), "{body}");
}

#[tokio::test]
async fn a_files_diff_past_the_count_budget_leaves_the_files_count_and_the_binary_line_out_and_the_page_renders() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.binary_blob(0xa1, 2_048);
    {
        let mut state = f.lore.state.lock().unwrap();
        state.diff = vec![file_change("Content/B.uasset", Action::Add, None, Some(0xa1))];
        // Only the counts' diff starts at the fork point; the merge box diffs from the target's head.
        state.late_diff = Some((sig(2).to_vec(), COUNT_BUDGET * 5));
    }
    let started = Instant::now();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(started.elapsed() < COUNT_BUDGET * 4, "the page waits for the budget, not the diff");
    let tabs = tabs(&body);
    assert!(tabs.contains("/files\">Files changed</a>"), "no files count: {tabs}");
    assert!(tabs.contains(r#"Revisions <span class="count">3</span></a>"#), "the revisions are counted in time: {tabs}");
    assert!(!details(&body).contains("<dt>Binary</dt>"), "{body}");
    assert!(body.contains(crate::browse_pages::tests::STALE), "a files count past the budget is partial: {body}");
}

#[tokio::test]
async fn the_counts_read_each_side_the_sizes_need_once_and_no_folder() {
    let f = fixture().await;
    f.binary_blob(0xa1, 2_048);
    f.binary_blob(0xa2, 5_000);
    let text = b"[Game]\nName=Swarog\n".to_vec();
    let fragment = Fragment { flags: 0, size_payload: text.len() as _, size_content: text.len() as _ };
    f.lore.state.lock().unwrap().blobs.insert(vec![0x31; 2], (fragment, text));
    f.lore.state.lock().unwrap().diff = vec![
        file_change("Content/A.umap", Action::Keep, Some(0xa1), Some(0xa2)),
        file_change("Config/B.ini", Action::Delete, Some(0x31), None),
        RevisionDiffResponse { payload: Some(Payload::Change(DiffChange {
            path: "Content".to_string(),
            action: Action::Keep as i32,
            node_type: NodeType::Directory as i32,
            content_from: Some(address(0x41)),
            content_to: Some(address(0x42)),
            ..Default::default()
        })) },
    ];
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut gets = f.lore.state.lock().unwrap().gets.clone();
    gets.sort();
    assert_eq!(gets, vec![vec![0x31; 2], vec![0xa1; 2], vec![0xa2; 2]], "one read per file side, none of a folder");
    assert!(tabs(&body).contains(r#"Files changed <span class="count">2</span></a>"#), "{body}");
    let line = format!(
        r#"<dt>Binary</dt><dd class="chg"><span class="a">+{}</span> <span class="d">−{}</span></dd>"#,
        size(2_952),
        size(0)
    );
    assert!(details(&body).contains(&line), "the text file adds nothing to the asset's growth: {line} missing: {body}");
}

fn header(binary: bool, conflict_count: u32) -> ContentDiffHeader {
    ContentDiffHeader { binary, has_conflicts: conflict_count > 0, conflict_count, ..Default::default() }
}

#[tokio::test]
async fn each_conflicting_file_names_its_kind_from_one_content_diff_over_the_ancestor() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![file_conflict("Content/Map.umap", 0x10), file_conflict("Config/Game.ini", 0x20)];
    f.content_diff(0x10, header(true, 0));
    f.content_diff(0x20, header(false, 2));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    for text in [
        r#"<li><span class="mono">Content&#x2f;Map.umap</span><span class="dim">binary · both sides changed</span></li>"#,
        r#"<li><span class="mono">Config&#x2f;Game.ini</span><span class="dim">text · 2 hunks</span></li>"#,
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    let requests = f.lore.state.lock().unwrap().content_diff_requests.clone();
    assert_eq!(requests.len(), 2, "one ContentDiff per conflict");
    for (request, base) in requests.iter().zip([0x10u8, 0x20]) {
        let hash = |a: &Option<Address>| a.as_ref().map(|a| a.hash.to_vec());
        assert_eq!(hash(&request.address_base), Some(vec![base; 2]), "over the ancestor's content");
        assert_eq!(hash(&request.address_from), Some(vec![base + 1; 2]), "the target's side");
        assert_eq!(hash(&request.address_to), Some(vec![base + 2; 2]), "the source's side");
        assert_eq!(request.max_diff_size, Some(1), "the header alone");
    }
}

#[tokio::test]
async fn a_text_conflict_with_one_hunk_is_singular_and_a_merge_with_no_region_names_no_kind() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![file_conflict("A.ini", 0x10), file_conflict("B.ini", 0x20)];
    f.content_diff(0x10, header(false, 1));
    f.content_diff(0x20, header(false, 0));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains(r#"<span class="mono">A.ini</span><span class="dim">text · 1 hunk</span>"#), "{shown}");
    assert!(shown.contains(r#"<span class="mono">B.ini</span></li>"#), "{shown}");
}

#[tokio::test]
async fn only_the_first_kind_cap_conflicts_are_read_and_the_rest_are_listed_by_path_alone() {
    let f = fixture().await;
    let count = KIND_CAP as u8 + 1;
    f.lore.state.lock().unwrap().diff = (0..count).map(|i| file_conflict(&format!("file{i:02}"), i * 4)).collect();
    for i in 0..count {
        f.content_diff(i * 4, header(true, 0));
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(f.lore.state.lock().unwrap().content_diff_requests.len(), KIND_CAP, "one read per conflict, at most the cap");
    let shown = merge_box(&body);
    assert_eq!(shown.matches("binary · both sides changed").count(), KIND_CAP, "{shown}");
    let last = format!(r#"<span class="mono">file{:02}</span></li>"#, KIND_CAP);
    assert!(shown.contains(&last), "the file past the cap is listed by path alone: {shown}");
}

#[tokio::test]
async fn kinds_past_the_count_budget_are_left_out_and_the_page_renders() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![file_conflict("A.ini", 0x10)];
    f.content_diff(0x10, header(false, 2));
    f.lore.state.lock().unwrap().late_content_diff = Some(COUNT_BUDGET * 5);
    let started = Instant::now();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(started.elapsed() < COUNT_BUDGET * 4, "the page waits for the budget, not the read");
    let shown = merge_box(&body);
    assert!(shown.contains(r#"<span class="mono">A.ini</span></li>"#) && !shown.contains("hunks"), "{shown}");
    assert!(body.contains(crate::browse_pages::tests::STALE), "kinds past the budget are partial: {body}");
}

#[tokio::test]
async fn a_failed_content_diff_names_no_kind_and_the_page_renders() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().diff = vec![file_conflict("A.ini", 0x10)];
    f.content_diff(0x10, header(false, 2));
    f.lore.state.lock().unwrap().refuse_method = Some(("ContentDiff", Code::Unavailable));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    assert!(shown.contains("1 file has conflicts") || shown.contains("conflict"), "{shown}");
    assert!(shown.contains(r#"<span class="mono">A.ini</span></li>"#) && !shown.contains("hunks"), "{shown}");
    assert!(body.contains(crate::browse_pages::tests::STALE), "a kind that failed is partial: {body}");
}

#[tokio::test]
async fn a_repository_past_the_first_page_of_names_is_named_by_its_own_read_and_the_page_is_whole() {
    let f = past_the_first_page_of_names().await;
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("game") && !body.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{body}");
    assert!(!body.contains(crate::browse_pages::tests::STALE), "a name read by id is no miss: {body}");
    assert!(f.lore.seen().iter().any(|seen| seen.method == "RepositoryGet"), "read by id");
}

#[tokio::test]
async fn a_failed_name_read_past_the_first_page_is_unknown_never_the_id_and_the_page_is_partial() {
    let f = past_the_first_page_of_names().await;
    f.lore.state.lock().unwrap().refuse_method = Some(("RepositoryGet", Code::Unavailable));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{body}");
    assert!(body.contains(crate::browse_pages::tests::STALE), "a failed name read is partial: {body}");
}

#[tokio::test]
async fn a_name_past_the_first_page_lore_does_not_find_is_unknown_and_the_page_is_whole() {
    let f = past_the_first_page_of_names().await;
    f.lore.state.lock().unwrap().refuse_method = Some(("RepositoryGet", Code::NotFound));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{body}");
    assert!(!body.contains(crate::browse_pages::tests::STALE), "not found is an answer, no banner Retry could clear: {body}");
}

/// [`fixture`] whose first `lorehub.list` page of names holds `OTHER` alone, with `REPO` past it.
pub(crate) async fn past_the_first_page_of_names() -> Fixture {
    let f = fixture().await;
    {
        let id: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&OTHER[i * 2..i * 2 + 2], 16).unwrap()).collect();
        let other = Repository { id: Bytes::from(id), name: "other".to_string(), ..Default::default() };
        f.lore.state.lock().unwrap().repositories.insert(0, other);
    }
    f.gateway.state.lock().unwrap().page = 1;
    f
}

#[tokio::test]
async fn a_merge_request_whose_target_branch_is_gone_is_unknown_and_the_page_is_whole() {
    let f = fixture().await;
    f.lore.state.lock().unwrap().branches.retain(|branch| branch.id != branch_id("main"));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(merge_box(&body).contains("Mergeability unknown"), "{body}");
    assert!(!body.contains(crate::browse_pages::tests::STALE), "a gone branch is an answer, no banner Retry could clear: {body}");
}

#[tokio::test]
async fn a_repository_name_that_cannot_be_read_is_unknown_never_the_id_and_the_page_is_partial() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{body}");
    assert!(body.contains(crate::browse_pages::tests::STALE), "an unread name is partial: {body}");
}

#[tokio::test]
async fn revisions_that_cannot_be_read_mark_the_revisions_page_partial() {
    let f = fixture().await;
    f.chain(2, 5);
    f.source(5, Some(("main", 2)));
    f.lore.state.lock().unwrap().refuse_method = Some(("BranchRevisionList", Code::Unavailable));
    let (status, body) = f.revisions().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(crate::browse_pages::tests::STALE), "unread revisions are partial: {body}");
}
