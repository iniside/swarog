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
use lore_wire::lore::model::v1::{Branch, BranchPoint, Repository};
use lore_wire::lore::thin_client::v1 as thin;
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::{DiffChange, DiffConflict, RevisionDiffResponse};
use lore_wire::urc::model::Revision as ListedRevision;
use serde_json::{json, Value};
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::review::NOW;
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::fake_lore::{FakeLore, THREE_WAY_BASE};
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
    pub(super) theirs: String,
    /// Bob's open merge request in `OTHER`.
    elsewhere: String,
    next_comment: u64,
}

/// The source branch of the user's merge request `mine`; the fake holds no branch of the others.
pub(super) const MINE: &str = "feature/mine";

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
    let id: Vec<u8> = (0..16)
        .map(|i| u8::from_str_radix(&REPO[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    state.repositories = vec![Repository {
        id: Bytes::from(id),
        name: "game".to_string(),
        default_branch_name: "main".to_string(),
        ..Default::default()
    }];
    state.branches = vec![
        Branch {
            id: branch_id("main"),
            name: "main".to_string(),
            latest: Bytes::from_static(&[1; 32]),
            ..Default::default()
        },
        Branch {
            id: branch_id(MINE),
            name: MINE.to_string(),
            latest: Bytes::from_static(&[2; 32]),
            ..Default::default()
        },
    ];
    // Any revision the repository is asked for by signature; a test of the head line seeds its own or none.
    state.revision = Some(thin::Revision {
        signature: Bytes::from_static(&[2; 32]),
        number: 7,
        ..Default::default()
    });
    drop(state);
    fake
}

pub(crate) async fn fixture() -> Fixture {
    fixture_with(Timeouts::DEFAULT).await
}

pub(super) async fn fixture_with(timeouts: Timeouts) -> Fixture {
    let fake = lore();
    let issuer = FakeIssuer::start().await;
    let gateway = FakeGateway::over(&fake);
    let (mine, theirs, elsewhere) = {
        let mut state = gateway.state.lock().unwrap();
        let reviews = &mut state.reviews;
        reviews.caller_id = USER_ID.to_string();
        reviews.users = vec![
            (USER_ID.to_string(), HANDLE.to_string()),
            (BOB.to_string(), BOB_HANDLE.to_string()),
        ];
        let id = |mr: Value| mr["id"].as_str().unwrap().to_string();
        let main = branch_hex("main");
        let mine = id(reviews.add(REPO, &branch_hex(MINE), &main, "Mine open", USER_ID, "open"));
        let theirs = id(reviews.add(REPO, &branch_hex("feature/theirs"), &main, "Theirs open", BOB, "open"));
        let elsewhere = id(reviews.add(OTHER, &branch_hex("feature/else"), &main, "Elsewhere open", BOB, "open"));
        let reviewer =
            json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": true, "rounds": 1 });
        reviews.reviewers.insert(mine.clone(), vec![reviewer]);
        (mine, theirs, elsewhere)
    };
    let addr = fake.serve(None).await;
    let served = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{served}"));
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), timeouts).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires,
    };
    let cookie = random_token();
    let session = Session::new(USER_ID.to_string(), HANDLE.to_string(), login);
    portal.sessions.insert(cookie.clone(), session.clone(), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        _issuer: issuer,
        app,
        session,
        cookie,
        gateway,
        lore: fake,
        mine,
        theirs,
        elsewhere,
        next_comment: 0,
    }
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
    pub(crate) async fn respond(
        &self,
        request: axum::http::request::Builder,
        body: Body,
    ) -> (StatusCode, Option<String>, String) {
        let request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        let response = self.app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let location = response
            .headers()
            .get(header::LOCATION)
            .map(|l| l.to_str().unwrap().to_string());
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, location, String::from_utf8(body.to_vec()).unwrap())
    }

    /// `request`'s status and body; it must answer a page, never a redirect.
    async fn send(&self, request: axum::http::request::Builder, body: Body) -> (StatusCode, String) {
        let (status, location, body) = self.respond(request, body).await;
        assert_eq!(
            location, None,
            "a page or a refused form answers the page, never a redirect"
        );
        (status, body)
    }

    pub(crate) async fn page(&self, path: &str) -> (StatusCode, String) {
        self.send(Request::get(path), Body::empty()).await
    }

    /// Where a form posted to `path` without a session is answered: the status and the Location.
    pub(crate) async fn signed_out_post(&self, path: &str, form: &str) -> (StatusCode, Option<String>) {
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let request = request.body(Body::from(form.to_string())).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let location = response.headers().get(header::LOCATION);
        let location = location.map(|l| l.to_str().unwrap().to_string());
        (response.status(), location)
    }

    /// The status and body of `path` asked without the session's cookie.
    pub(crate) async fn signed_out_page(&self, path: &str) -> (StatusCode, String) {
        let response = self
            .app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// Posts `form` with the session's CSRF token to op `op` of merge request `mr` in `REPO`.
    pub(crate) async fn post(&self, mr: &str, op: &str, form: &str) -> (StatusCode, String) {
        self.post_raw(
            &format!("/r/{REPO}/mr/{mr}/{op}"),
            &format!("csrf={}&{form}", self.session.csrf),
        )
        .await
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
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::SEE_OTHER, ""),
            "{op}: a form the op took redirects"
        );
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
        self.gateway
            .state
            .lock()
            .unwrap()
            .reviews
            .comments
            .entry(mr.to_string())
            .or_default()
            .push(comment);
        id
    }

    /// The paths of the review calls the gateway took.
    pub(crate) fn review_calls(&self) -> Vec<String> {
        self.gateway
            .calls()
            .into_iter()
            .map(|c| c.path)
            .filter(|p| p.starts_with("/review/"))
            .collect()
    }

    /// The paths of the review calls a page made itself: [`Fixture::review_calls`] without the shell's counts, the
    /// one-row `review.list` of the user's open merge requests as reviewer or as author.
    fn page_review_calls(&self) -> Vec<String> {
        let calls = self
            .gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.starts_with("/review/") && !c.is_shell_count(USER_ID));
        calls.map(|c| c.path).collect()
    }

    /// The bodies of the `review.get` calls.
    fn gets(&self) -> Vec<Value> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.ends_with("/get"))
            .map(|c| c.body)
            .collect()
    }

    fn merge_request(&self, mr: &str) -> Value {
        self.gateway
            .state
            .lock()
            .unwrap()
            .reviews
            .merge_requests
            .iter()
            .find(|m| m["id"] == mr)
            .unwrap()
            .clone()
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
    assert!(
        body.contains(&format!(r#"action="{mr}/edit""#)),
        "the author's Edit form: {body}"
    );
    assert!(
        body.contains(&format!(r#"action="{mr}/reviewers""#)),
        "the author's reviewers form: {body}"
    );
    assert!(body.contains(&format!(r#"formaction="{mr}/close""#)), "Close: {body}");
    assert!(
        !body.contains(r#"value="approve""#) && !body.contains(r#"value="request_changes""#),
        "the author has no verdict: {body}"
    );
    assert!(
        !body.contains(&format!(r#"action="{mr}/ready""#)),
        "not a draft: {body}"
    );
}

#[tokio::test]
async fn edit_and_ready_are_hidden_from_a_non_author_who_may_review() {
    let f = fixture().await;
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .merge_requests
        .iter_mut()
        .find(|m| m["id"] == f.theirs.as_str())
        .unwrap()["draft"] = json!(1);
    let (status, body) = f.page(&f.path(&f.theirs)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mr = escaped(&f.path(&f.theirs));
    assert!(body.contains(r#"<span class="badge plain">draft</span>"#), "{body}");
    assert!(
        !body.contains(&format!(r#"action="{mr}/edit""#)),
        "Edit shown to a non-author: {body}"
    );
    assert!(
        !body.contains(&format!(r#"action="{mr}/reviewers""#)),
        "reviewers form shown to a non-author: {body}"
    );
    assert!(
        !body.contains(&format!(r#"action="{mr}/ready""#)),
        "Mark ready shown to a non-author: {body}"
    );
    assert!(
        body.contains(&format!(r#"action="{mr}/review""#)),
        "a reader reviews: {body}"
    );
    let cancel = format!(
        r#"<a class="btn" href="{mr}">Cancel</a><button class="btn primary" type="submit">Submit review</button>"#
    );
    assert!(
        body.contains(&cancel),
        "Cancel in the review popover reloads the page: {body}"
    );
    let (_, body) = f.page(&format!("{}?cursor=50", f.path(&f.theirs))).await;
    let cancel = format!(
        r#"<a class="btn" href="{}">Cancel</a>"#,
        escaped(&format!("{}?cursor=50", f.path(&f.theirs)))
    );
    assert!(body.contains(&cancel), "Cancel keeps the comment page: {body}");
}

#[tokio::test]
async fn the_details_id_is_mr_and_the_number() {
    let f = fixture().await;
    let number = f.merge_request(&f.mine)["number"].clone();
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!(r#"<dt>Id</dt><dd class="mono">mr:{number}</dd>"#)),
        "{body}"
    );
    assert!(
        !body.contains(r#"<dt>Id</dt><dd class="mono">!"#),
        "the old !N id is gone: {body}"
    );
}

#[tokio::test]
async fn reviewers_who_have_not_reviewed_are_pending_chips_beside_the_approvals() {
    let f = fixture().await;
    let reviewers = vec![
        json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": true, "rounds": 1 }),
        json!({ "user_id": "carl-id", "handle": "Carl#9012", "state": "requested" }),
    ];
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .reviewers
        .insert(f.mine.clone(), reviewers);
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shown = merge_box(&body);
    let row = &shown[..shown.find("No changes requested").unwrap_or_else(|| panic!("{shown}"))];
    assert!(
        row.contains(r#"<span class="rs approved">"#) && row.contains("Bob#5678</span>"),
        "{row}"
    );
    let pending = r#"<span class="rs pending"><span class="dot"><svg class="i" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"></circle></svg></span>Carl#9012</span>"#;
    assert!(
        row.contains(pending),
        "the pending reviewer's chip in the approvals row: {row}"
    );
    assert!(!body.contains("carl-id"), "a user id is never shown: {body}");
}

#[tokio::test]
async fn an_approval_of_an_older_revision_is_not_counted_and_says_so_with_the_round() {
    let f = fixture().await;
    let reviewers =
        vec![json!({ "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": false, "rounds": 2 })];
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.reviews.reviewers.insert(f.mine.clone(), reviewers);
        // Round 2 is the default limit, which lifts the gate; this test is about the stale approval.
        state.reviews.rules = Some(
            json!({ "review_required": true, "round_limit": 3, "approvals_required": 1, "override_allowed": true, "revision": 0 }),
        );
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("Approved an older revision") && body.contains("round 2"),
        "{body}"
    );
    assert!(
        body.contains("Bob#5678 approved an older revision"),
        "the box lists it apart: {body}"
    );
    assert!(body.contains("0 approvals"), "it is not counted: {body}");
    assert!(!body.contains(r#"<span class="rs approved">"#), "{body}");
    let shown = merge_box(&body);
    assert!(
        shown.contains("Not ready to merge") && !shown.contains("Ready to merge"),
        "{shown}"
    );
    assert!(
        !shown.contains("Run with the Lore client"),
        "no merge commands: {shown}"
    );
    assert!(shown.contains("Ask Bob#5678 to review the new revision."), "{shown}");
}

#[tokio::test]
async fn a_review_of_a_head_the_source_has_left_is_refused_and_records_nothing() {
    let f = fixture().await;
    let theirs = f.theirs.clone();
    f.set(&theirs, "source_head", json!("b".repeat(64)));
    let head = "a".repeat(64);
    let form = format!("csrf={}&verdict=approve&body=&head={head}", f.session.csrf);
    let (status, body) = f.post_raw(&format!("/r/{REPO}/mr/{theirs}/review"), &form).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains("The merge request moved on; review the new head."),
        "{body}"
    );
    assert!(
        f.gateway
            .state
            .lock()
            .unwrap()
            .reviews
            .reviewers
            .get(&theirs)
            .is_none_or(|r| r.is_empty()),
        "no review recorded"
    );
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
    assert!(
        body.contains("Why &lt;script&gt;x&lt;/script&gt;?"),
        "a body's HTML is escaped: {body}"
    );
    assert!(body.contains("<strong>fog</strong>"), "a body is markdown: {body}");
    let at = |text: &str| body.find(text).unwrap_or_else(|| panic!("{text} missing: {body}"));
    let (why, fog, resolved, done) = (
        at("Why"),
        at("<strong>fog</strong>"),
        at(r#"<div class="thread resolved""#),
        at("Done here."),
    );
    assert!(
        why < fog && fog < resolved && resolved < done,
        "the reply sits in its root's thread, before the resolved one: {body}"
    );
    assert_eq!(
        body.matches("Resolve thread").count(),
        1,
        "one unresolved thread: {body}"
    );
    assert!(
        body.contains(&format!(r#"name="thread_root" value="{root}""#)),
        "{body}"
    );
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
    assert!(
        body.contains(&format!(
            r#"href="{}?cursor=50">Later comments"#,
            escaped(&f.path(&mine))
        )),
        "{body}"
    );
    assert!(
        !body.contains("First comments") && !body.contains("reply number 50<"),
        "{body}"
    );
    let (status, body) = f.page(&format!("{}?cursor=50", f.path(&mine))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(f.gets().last().unwrap(), &json!({ "cursor": "50", "limit": 50 }));
    assert!(
        body.contains("reply number 50") && !body.contains("first root"),
        "{body}"
    );
    assert!(
        body.contains(&format!(r#"href="{}">First comments"#, escaped(&f.path(&mine)))),
        "{body}"
    );
    assert!(
        !body.contains("Later comments") && !body.contains("Resolve thread"),
        "{body}"
    );
}

#[tokio::test]
async fn each_form_succeeds_and_redirects_to_the_page() {
    let mut f = fixture().await;
    let (mine, theirs) = (f.mine.clone(), f.theirs.clone());
    let (status, body) = f.posted(&mine, "comment", "body=Looks+good").await;
    assert_eq!((status, body.contains("Looks good")), (StatusCode::OK, true), "{body}");
    let root = f.comment(&mine, bob(), "a question", "", false);
    let (status, body) = f
        .posted(&mine, "comment", &format!("thread_root={root}&body=an+answer"))
        .await;
    assert_eq!((status, body.contains("an answer")), (StatusCode::OK, true), "{body}");
    let (status, body) = f
        .posted(&mine, "resolve", &format!("comment_id={root}&thread_root={root}&body="))
        .await;
    assert_eq!(
        (status, body.contains(r#"<div class="thread resolved"#)),
        (StatusCode::OK, true),
        "{body}"
    );
    assert!(
        body.contains("Resolved by aiko.tanaka"),
        "resolved_by_handle shown after resolve: {body}"
    );
    let (status, body) = f
        .posted(&theirs, "review", "verdict=request_changes&body=Fix+the+fog")
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<span class="rs changes">"#) && body.contains("Fix the fog"),
        "{body}"
    );
    let head = "a".repeat(64);
    let (status, body) = f
        .posted(&theirs, "review", &format!("verdict=approve&body=&head={head}"))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = f
        .gateway
        .calls()
        .into_iter()
        .rfind(|c| c.path.ends_with("/review"))
        .unwrap();
    assert_eq!(
        sent.body["head"],
        json!(head),
        "the review post carries the page's head"
    );
    assert!(
        body.contains(&format!(r#"name="head" value="{head}""#)),
        "the form posts the head: {body}"
    );
    let (status, body) = f.posted(&mine, "reviewers", "reviewers=+Bob%235678+,").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = f
        .gateway
        .calls()
        .into_iter()
        .rfind(|c| c.path.ends_with("/reviewers"))
        .unwrap();
    assert_eq!(
        sent.body,
        json!({ "reviewers": ["Bob#5678"] }),
        "handles split and trimmed"
    );
    let (status, body) = f
        .posted(&mine, "edit", "title=Renamed&description=Now+with+*fog*")
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Renamed") && body.contains("<em>fog</em>"), "{body}");
    let (status, body) = f.posted(&mine, "close", "body=").await;
    assert_eq!(
        (status, body.contains(r#"<span class="badge err">closed</span>"#)),
        (StatusCode::OK, true),
        "{body}"
    );
    assert!(
        body.contains("/reopen") && !body.contains("Leave a comment"),
        "a closed one takes Reopen, no comment: {body}"
    );
    let (status, body) = f.posted(&mine, "reopen", "").await;
    assert_eq!(
        (status, body.contains(r#"<span class="badge info">open</span>"#)),
        (StatusCode::OK, true),
        "{body}"
    );
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .merge_requests
        .iter_mut()
        .find(|m| m["id"] == mine.as_str())
        .unwrap()["draft"] = json!(1);
    let (status, body) = f.posted(&mine, "ready", "").await;
    assert_eq!(
        (status, body.contains(r#"<span class="badge info">open</span>"#)),
        (StatusCode::OK, true),
        "{body}"
    );
    assert_eq!(f.merge_request(&mine)["draft"], json!(0));
    let location = f.redirect(&mine, "comment", "cursor=50&body=On+a+later+page").await;
    assert_eq!(
        location,
        format!("{}?cursor=50", f.path(&mine)),
        "the cursor the form sent is kept"
    );
    let location = f.redirect(&mine, "comment", "cursor=a%2Fb+c%26d&body=Odd+cursor").await;
    assert_eq!(
        location,
        format!("{}?cursor=a%2Fb+c%26d", f.path(&mine)),
        "the kept cursor is URL-encoded"
    );
}

#[tokio::test]
async fn each_refusal_is_its_banner_over_the_values_sent() {
    let mut f = fixture().await;
    let (mine, theirs) = (f.mine.clone(), f.theirs.clone());
    let cases = [
        (
            &mine,
            "comment",
            "body=".to_string(),
            StatusCode::BAD_REQUEST,
            "Body must not be empty.",
        ),
        (
            &mine,
            "review",
            "verdict=approve&body=Self+praise".to_string(),
            StatusCode::BAD_REQUEST,
            "The author cannot review their own merge request.",
        ),
        (
            &theirs,
            "edit",
            "title=Mine+now&description=".to_string(),
            StatusCode::FORBIDDEN,
            "Only the author may do that.",
        ),
        (
            &mine,
            "edit",
            "title=&description=Kept+text".to_string(),
            StatusCode::BAD_REQUEST,
            "Title must be 1 to 200 bytes.",
        ),
        (
            &mine,
            "reviewers",
            "reviewers=Nobody%230000".to_string(),
            StatusCode::BAD_REQUEST,
            "No user with that reviewer handle.",
        ),
        (
            &mine,
            "reopen",
            String::new(),
            StatusCode::CONFLICT,
            "Merge request is not closed.",
        ),
        (
            &mine,
            "resolve",
            "comment_id=not-a-comment".to_string(),
            StatusCode::BAD_REQUEST,
            "No comment with that id in this merge request.",
        ),
    ];
    for (mr, op, form, status, banner) in cases {
        let (answered, body) = f.post(mr, op, &form).await;
        assert_eq!(answered, status, "{op}: {body}");
        assert!(
            body.contains(&format!(
                r#"<div class="banner err" style="margin-bottom: 12px"><div class="grow">{banner}</div></div>"#
            )),
            "{op}: {body}"
        );
        assert_eq!(body.matches(r#"<div class="banner"#).count(), 1, "{op}: one banner");
    }
    let (_, body) = f.post(&mine, "edit", "title=&description=Kept+text").await;
    assert!(
        body.contains(">Kept text</textarea>") && body.contains(r#"<details class="pop-anchor" open>"#),
        "{body}"
    );
    let (_, body) = f.post(&mine, "reviewers", "reviewers=Nobody%230000").await;
    assert!(body.contains(r#"value="Nobody#0000""#), "{body}");
    let location = f
        .redirect(&theirs, "review", "verdict=request_changes&body=Kept+review")
        .await;
    assert_eq!(
        location,
        f.path(&theirs),
        "an accepted review redirects, keeping no text"
    );

    let root = f.comment(&mine, bob(), "a question", "", false);
    f.gateway.state.lock().unwrap().reviews.write_refusal = Some((StatusCode::SERVICE_UNAVAILABLE, ""));
    let (status, body) = f.post(&mine, "comment", "body=Kept+comment").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(
        body.contains("Commenting is unavailable right now. Try again later.")
            && body.contains(">Kept comment</textarea>"),
        "{body}"
    );
    f.gateway.state.lock().unwrap().reviews.write_refusal = Some((StatusCode::CONFLICT, "merge request is not open"));
    let (status, body) = f
        .post(&mine, "comment", &format!("thread_root={root}&body=Kept+reply"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains("Merge request is not open.") && body.contains(r#"value="Kept reply""#),
        "{body}"
    );
    f.gateway.state.lock().unwrap().reviews.write_refusal = Some((StatusCode::NOT_FOUND, ""));
    let (status, _) = f.post(&mine, "close", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a NotFound write is the not-found page");
}

#[tokio::test]
async fn a_merge_request_of_another_or_an_unreadable_repository_is_not_found() {
    let f = fixture().await;
    let (status, body) = f.page(&f.path(&f.elsewhere)).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a merge request of OTHER under REPO's URL: {body}"
    );
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/{}", f.mine)).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a merge request of REPO under OTHER's URL"
    );
    let (status, body) = f.page(&format!("/r/{OTHER}/mr/{}", f.elsewhere)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let crumb = format!(
        r#"<a class="mono" href="&#x2f;r&#x2f;{OTHER}">{}</a>"#,
        crate::repository_names::UNKNOWN_REPOSITORY
    );
    assert!(body.contains(&crumb), "no name: unknown, never the id: {body}");
    f.gateway.state.lock().unwrap().reviews.unreadable = vec![OTHER.to_string()];
    let (status, _) = f.page(&format!("/r/{OTHER}/mr/{}", f.elsewhere)).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an unreadable repository's merge request"
    );
    let calls = f.page_review_calls().len();
    let (status, _) = f.page(&format!("/r/not-an-id/mr/{}", f.mine)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = f
        .post_raw(
            &format!("/r/not-an-id/mr/{}/comment", f.mine),
            &format!("csrf={}&body=x", f.session.csrf),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        f.page_review_calls().len(),
        calls,
        "a URL naming no repository calls nothing"
    );
    let (status, _) = f.page(&format!("{}?cursor=x", f.path(&encoded("no/such")))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a merge request id that is not one");
    let (status, _) = f.page(&format!("{}?cursor=x", f.path(&f.mine))).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a cursor review.get refuses names no page"
    );
    assert_eq!(
        f.gets().last().unwrap()["cursor"],
        "x",
        "review.get took the cursor and refused it"
    );
}

#[tokio::test]
async fn a_form_without_the_csrf_token_is_refused_with_no_call() {
    let f = fixture().await;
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
        for form in ["body=x", "csrf=wrong&body=x"] {
            let (status, _) = f.post_raw(&format!("{}/{op}", f.path(&f.mine)), form).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{op} {form}");
        }
    }
    assert_eq!(f.review_calls(), Vec::<String>::new());
}

#[tokio::test]
async fn resolved_threads_show_resolver_handle_or_fall_back_to_resolved() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        let comments = state.reviews.comments.entry(f.mine.clone()).or_default();
        comments.push(json!({
            "id": "00000000-0000-4000-9000-000000000001",
            "author_id": USER_ID,
            "author_handle": HANDLE,
            "body": "Named resolver",
            "file": "Config/DefaultEngine.ini",
            "line": 10,
            "side": "new",
            "revision": "",
            "thread_root": "",
            "resolved": 1,
            "resolved_by_handle": BOB_HANDLE,
            "created_at": NOW,
        }));
        comments.push(json!({
            "id": "00000000-0000-4000-9000-000000000002",
            "author_id": USER_ID,
            "author_handle": HANDLE,
            "body": "Purged resolver",
            "file": "",
            "line": 0,
            "side": "",
            "revision": "",
            "thread_root": "",
            "resolved": 1,
            "resolved_by_handle": "",
            "created_at": NOW,
        }));
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"Resolved by Bob#5678 · <span class="mono">Config&#x2f;DefaultEngine.ini</span></div>"#),
        "{body}"
    );
    assert!(
        body.contains(r#"border-bottom: 1px solid var(--border)">Resolved</div>"#),
        "{body}"
    );
}

#[tokio::test]
async fn timeline_renders_all_event_kinds_with_empty_actor_fallback_and_html_escaping() {
    let f = fixture().await;
    let pushed_rev = "1".repeat(64);
    let override_rev = "2".repeat(64);
    let merge_rev = "3".repeat(64);
    let events = vec![
        json!({ "id": "e01", "kind": "opened", "actor_id": USER_ID, "actor_handle": HANDLE, "detail": "", "created_at": NOW }),
        json!({ "id": "e02", "kind": "ready", "actor_id": USER_ID, "actor_handle": HANDLE, "detail": "", "created_at": NOW }),
        json!({ "id": "e03", "kind": "edited", "actor_id": USER_ID, "actor_handle": HANDLE, "detail": "", "created_at": NOW }),
        json!({ "id": "e04", "kind": "reviewers", "actor_id": USER_ID, "actor_handle": HANDLE, "detail": "+Bob#5678,-<script>x</script>", "created_at": NOW }),
        json!({ "id": "e05", "kind": "pushed", "actor_id": "", "actor_handle": "", "detail": pushed_rev, "created_at": NOW }),
        json!({ "id": "e06", "kind": "reviewed", "actor_id": BOB, "actor_handle": BOB_HANDLE, "detail": "approve", "created_at": NOW }),
        json!({ "id": "e07", "kind": "reviewed", "actor_id": BOB, "actor_handle": BOB_HANDLE, "detail": "request_changes", "created_at": NOW }),
        json!({ "id": "e08", "kind": "overridden", "actor_id": USER_ID, "actor_handle": HANDLE, "detail": override_rev, "created_at": NOW }),
        json!({ "id": "e09", "kind": "resolved", "actor_id": USER_ID, "actor_handle": HANDLE, "detail": "src/<evil>.rs", "created_at": NOW }),
        json!({ "id": "e10", "kind": "resolved", "actor_id": "", "actor_handle": "", "detail": "00000000-0000-4000-9000-000000000001", "created_at": NOW }),
        json!({ "id": "e11", "kind": "closed", "actor_id": "", "actor_handle": "<script>bad</script>", "detail": "", "created_at": NOW }),
        json!({ "id": "e12", "kind": "reopened", "actor_id": BOB, "actor_handle": BOB_HANDLE, "detail": "", "created_at": NOW }),
        json!({ "id": "e13", "kind": "merged", "actor_id": "", "actor_handle": "", "detail": merge_rev, "created_at": NOW }),
    ];
    f.gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .timeline_events
        .insert(f.mine.clone(), events);
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rev_link = |rev: &str| {
        format!(
            r#"<a class="mono" href="{}&#x2f;rev&#x2f;{rev}">rev:{}</a>"#,
            escaped(&format!("/r/{REPO}")),
            &rev[..7]
        )
    };
    for expected in [
        "<b>aiko.tanaka</b> opened",
        "<b>aiko.tanaka</b> marked ready for review",
        "<b>aiko.tanaka</b> edited title or description",
        "<b>aiko.tanaka</b> requested review from <b>Bob#5678</b> and removed <b>&lt;script&gt;x&lt;&#x2f;script&gt;</b>",
        &format!("<span>Pushed {} <span class=\"dim\">", rev_link(&pushed_rev)),
        "<b>Bob#5678</b> approved",
        "<b>Bob#5678</b> requested changes",
        &format!("<b>aiko.tanaka</b> overrode review blockers at {}", rev_link(&override_rev)),
        r#"<b>aiko.tanaka</b> resolved a thread on <span class="mono">src&#x2f;&lt;evil&gt;.rs</span>"#,
        "<span>Resolved a thread <span class=\"dim\">",
        "<b>&lt;script&gt;bad&lt;&#x2f;script&gt;</b> closed",
        "<b>Bob#5678</b> reopened",
        &format!("<span>Merged as {} <span class=\"dim\">", rev_link(&merge_rev)),
    ] {
        assert!(body.contains(expected), "{expected} missing: {body}");
    }
    assert!(!body.contains("<script>"), "raw HTML escaped: {body}");
    assert!(
        !body.contains(&format!(">{pushed_rev}<")) && !body.contains(&format!(">{merge_rev}<")),
        "64-hex shortened in text: {body}"
    );
    assert!(
        !body.contains("00000000-0000-4000-9000-000000000001"),
        "comment uuid hidden in resolved row: {body}"
    );
    assert!(!body.contains("<b></b>"), "no blank author bold tag: {body}");
}

#[tokio::test]
async fn a_failed_timeline_read_marks_the_page_stale_without_failing_the_page() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "timeline down".to_string()));
        state.review_status_when = Some(|body| body["limit"] == 100 && body.get("state").is_none());
    }
    let (status, body) = f.page(&f.path(&f.mine)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Mine open"), "page still renders: {body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "stale banner shown: {body}"
    );
    assert!(
        !body.contains(r#"<div class="ev">"#),
        "no timeline rows rendered on failure: {body}"
    );
}

/// The merge box of `body`: the page from the box on.
pub(super) fn merge_box(body: &str) -> &str {
    let at = body
        .find(r#"<div class="mbox""#)
        .unwrap_or_else(|| panic!("no merge box: {body}"));
    &body[at..]
}

pub(crate) fn conflict(path: &str) -> RevisionDiffResponse {
    let change = || DiffChange {
        path: path.to_string(),
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Conflict(DiffConflict {
            change_from: Some(change()),
            change_to: Some(change()),
        })),
    }
}

/// A conflict whose `from` half lies in the linked repository at stream index 1: the diff hides it.
pub(crate) fn linked_conflict(path: &str) -> RevisionDiffResponse {
    let change = |index| DiffChange {
        path: path.to_string(),
        link_repository_index: index,
        ..Default::default()
    };
    RevisionDiffResponse {
        payload: Some(Payload::Conflict(DiffConflict {
            change_from: Some(change(1)),
            change_to: Some(change(0)),
        })),
    }
}

pub(crate) fn change(path: &str) -> RevisionDiffResponse {
    RevisionDiffResponse {
        payload: Some(Payload::Change(DiffChange {
            path: path.to_string(),
            ..Default::default()
        })),
    }
}

impl Fixture {
    pub(crate) fn set(&self, mr: &str, field: &str, value: Value) {
        let mut state = self.gateway.state.lock().unwrap();
        state.reviews.merge_requests.iter_mut().find(|m| m["id"] == mr).unwrap()[field] = value;
    }

    pub(super) fn lore_calls(&self) -> Vec<&'static str> {
        self.lore.seen().into_iter().map(|seen| seen.method).collect()
    }

    /// Whether a `RevisionDiff` was asked from the common ancestor of a conflicted stream.
    pub(crate) fn read_from_the_base(&self) -> bool {
        let state = self.lore.state.lock().unwrap();
        state.diff_requests.iter().any(|(from, _)| from == &THREE_WAY_BASE)
    }

    pub(super) fn lock_calls(&self) -> Vec<Value> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.ends_with("/locks/list"))
            .map(|c| c.body)
            .collect()
    }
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
        let stack = fork.map(|(parent, at)| BranchPoint {
            branch_id: branch_id(parent),
            revision_signature: sig(at),
        });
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
        let mr = state
            .reviews
            .merge_requests
            .iter_mut()
            .find(|m| m["id"] == self.mine.as_str())
            .unwrap();
        mr["source_head"] = json!(sig_hex(head));
    }

    /// Renames `mine`'s source branch in the fake; review keeps its id.
    pub(super) fn rename_source(&self, name: &str) {
        let mut lore = self.lore.state.lock().unwrap();
        lore.branches
            .iter_mut()
            .find(|branch| branch.id == branch_id(MINE))
            .unwrap()
            .name = name.to_string();
    }

    pub(crate) async fn revisions(&self) -> (StatusCode, String) {
        self.page(&format!("{}/revisions", self.path(&self.mine))).await
    }

    /// The number the fake gave merge request `id`.
    pub(crate) fn number_of(&self, id: &str) -> i64 {
        let state = self.gateway.state.lock().unwrap();
        state
            .reviews
            .merge_requests
            .iter()
            .find(|m| m["id"] == id)
            .expect("no such merge request")["number"]
            .as_i64()
            .unwrap()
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
        let calls: Vec<_> = self
            .gateway
            .calls()
            .into_iter()
            .filter(|c| c.path == format!("/lorehub/repositories/{REPO}/users"))
            .collect();
        for call in &calls {
            assert_eq!(call.body, json!({ "ids": [BOB] }), "the page's distinct ids");
            assert!(
                call.bearer.as_deref().is_some_and(|b| b.starts_with("Bearer ")),
                "the session's token"
            );
        }
        calls.len()
    }
}

/// The tab bar of a merge request page.
pub(crate) fn tabs(body: &str) -> &str {
    let start = body.find(r#"<div class="tabs""#).expect("the page has its tabs");
    &body[start..start + body[start..].find("</div>").unwrap()]
}

#[path = "merge_action_tests.rs"]
mod action_tests;
#[path = "merge_box_approvals_tests.rs"]
mod box_approvals_tests;
#[path = "merge_request_box_tests.rs"]
mod box_tests;
#[path = "merge_request_checks_tests.rs"]
mod checks_tests;
#[path = "merge_request_counts_tests.rs"]
mod counts_tests;
#[path = "merge_request_owners_tests.rs"]
mod owners_tests;
#[path = "merge_request_panel_tests.rs"]
mod panel_tests;
#[path = "merge_request_update_tests.rs"]
mod update_tests;

pub(crate) use counts_tests::past_the_first_page_of_names;
