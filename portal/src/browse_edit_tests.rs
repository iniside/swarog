//! Changing a file in the browser: what is offered, what is sent, and what is said when nothing was saved.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::prelude::{Engine as _, BASE64_STANDARD};
use lore_wire::lore::thin_client::v1::NodeType;
use serde_json::{json, Value};
use tonic::codegen::Bytes;
use tonic::Code;
use tower::ServiceExt as _;

use crate::browse_pages::tests::{
    anonymous_get, anonymous_portal, hex, lore, node_of, page, rooted, sig, stored, tuned, typed, REPO,
};
use crate::edit_action::{told_of, Kind, Outcome, Press};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::FakeIssuer;
use crate::gateway::changes::{Change, FileAction, NewBranch};
use crate::limits::MAX_CHANGE_BYTES;
use crate::lore::fake_lore::FakeLore;
use crate::lore::SCAN_BOUND;
use crate::session::{Session, SESSION_COOKIE};
use crate::Portal;

pub(super) const HEAD: [u8; 32] = [1; 32];
pub(super) const NEXT: [u8; 32] = [2; 32];

pub(super) struct Fixture {
    pub(super) app: Router,
    pub(super) cookie: String,
    pub(super) session: Arc<Session>,
    pub(super) lore: FakeLore,
    pub(super) gateway: FakeGateway,
    pub(super) issuer: FakeIssuer,
}

/// A writer of a repository whose `main` holds `a b.txt` with `content`.
pub(super) async fn fixture(content: &[u8]) -> Fixture {
    fixture_with(content, |_| ()).await
}

/// [`fixture`] with `tune` applied to the portal before it serves.
pub(super) async fn fixture_with(content: &[u8], tune: impl FnOnce(&mut Portal)) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let lore = lore(Vec::new());
    let file = stored(&lore, "a b.txt", content);
    let lore = rooted(lore, vec![file]);
    let gateway = FakeGateway::over(&lore);
    gateway.state.lock().unwrap().actions = Some(vec!["read".to_string(), "write".to_string()]);
    let (app, cookie, session) = tuned(&issuer, &lore, &gateway, |portal| {
        portal.lore.scan_bound = SCAN_BOUND;
        tune(portal);
    })
    .await;
    Fixture {
        app,
        cookie,
        session,
        lore,
        gateway,
        issuer,
    }
}

fn path(route: &str) -> String {
    format!("/r/{REPO}/{route}/a%20b.txt")
}

/// `text` as a form field.
pub(super) fn field(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// The text a browser has in the text area of `body`: without the first line end, line ends as LF, references read.
pub(super) fn area(body: &str) -> String {
    let start = body.find("<textarea").unwrap_or_else(|| panic!("no text area: {body}"));
    let start = start + body[start..].find('>').unwrap() + 1;
    let inner = &body[start..start + body[start..].find("</textarea>").unwrap()];
    let text = inner.replace("\r\n", "\n").replace('\r', "\n");
    let mut text = text
        .strip_prefix('\n')
        .expect("the text area starts with a line end")
        .to_string();
    for (reference, character) in [
        ("lt", "<"),
        ("gt", ">"),
        ("quot", "\""),
        ("#x27", "'"),
        ("#x2f", "/"),
        ("amp", "&"),
    ] {
        text = text.replace(&format!("&{reference};"), character);
    }
    text
}

pub(super) fn input<'a>(body: &'a str, name: &str) -> &'a str {
    let start = body
        .find(&format!(r#"name="{name}""#))
        .unwrap_or_else(|| panic!("no {name}: {body}"));
    let value = &body[start + body[start..].find(r#"value=""#).unwrap() + 7..];
    &value[..value.find('"').unwrap()]
}

impl Fixture {
    async fn opened(&self) -> String {
        let (status, body) = page(&self.app, &path("edit"), &self.cookie).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    pub(super) async fn send(&self, path: &str, form: String) -> (StatusCode, Option<String>, String) {
        self.send_as(Some(&self.cookie), false, path, form).await
    }

    /// Sends `form` with the cookie of a session, or none; `own_page` as a browser does from a page of the portal.
    pub(super) async fn send_as(
        &self,
        cookie: Option<&str>,
        own_page: bool,
        path: &str,
        form: String,
    ) -> (StatusCode, Option<String>, String) {
        let mut request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"));
        }
        if own_page {
            request = request.header("sec-fetch-site", "same-origin");
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(form)).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let location = response.headers().get(header::LOCATION);
        let location = location.map(|l| l.to_str().unwrap().to_string());
        let body = to_bytes(response.into_body(), 1 << 24).await.unwrap();
        (status, location, String::from_utf8(body.to_vec()).unwrap())
    }

    fn form(&self, head: &[u8], text: &str) -> String {
        let text = field(&text.replace('\n', "\r\n"));
        format!(
            "csrf={}&branch=main&where=here&head={}&message=Edit+it&text={text}",
            self.session.csrf,
            hex(head)
        )
    }

    async fn save(&self, text: &str) -> (StatusCode, Option<String>, String) {
        self.send(&path("edit"), self.form(&HEAD, text)).await
    }

    pub(super) fn answers(&self, status: StatusCode, answer: &str) {
        self.gateway.state.lock().unwrap().commit_answer = Some((status, answer.to_string()));
    }

    fn refuses(&self, refusal: Value) {
        self.answers(
            StatusCode::OK,
            &json!({ "state": "refused", "refusal": refusal }).to_string(),
        );
    }

    /// The branch gets a new head at which the file holds `content` once a change was sent.
    pub(super) fn moves(&self, content: &[u8]) {
        let root = vec![stored(&self.lore, "a b.txt", content)];
        self.gateway.state.lock().unwrap().commit_moves = Some((Bytes::from_static(&NEXT), root));
    }

    pub(super) fn sent(&self) -> Vec<Value> {
        let calls = self.gateway.calls().into_iter();
        calls.filter(|c| c.path.ends_with("/changes")).map(|c| c.body).collect()
    }
}

pub(super) fn content(sent: &Value) -> Vec<u8> {
    BASE64_STANDARD
        .decode(sent["files"][0]["content"].as_str().unwrap())
        .unwrap()
}

pub(super) fn has(body: &str, texts: &[&str]) {
    for text in texts {
        assert!(body.contains(text), "{text} missing: {body}");
    }
}

#[tokio::test]
async fn a_file_opened_and_saved_without_typing_is_the_same_and_nothing_is_sent() {
    let texts = [
        "",
        "one",
        "\n\none\n",
        "one\r\ntwo\r\n",
        "one\r\ntwo\nthree\r\n\n",
        "\u{feff}one\r\ntwo",
        " \t</textarea><b>&lt;&amp;\"'/ \u{feff}\u{2028}\u{85}\u{c}\u{1}\u{7f} z\u{301}\u{1f600}\n",
    ];
    for text in texts {
        let f = fixture(text.as_bytes()).await;
        let shown = area(&f.opened().await);
        let (status, _, body) = f.save(&shown).await;
        assert_eq!(status, StatusCode::OK, "{text:?}: {body}");
        has(&body, &["Nothing to save: the file is as it was."]);
        assert_eq!(area(&body), shown, "{text:?}");
        assert!(f.sent().is_empty(), "{text:?}");
    }
}

#[tokio::test]
async fn a_changed_line_is_sent_once_with_every_other_byte_as_it_was() {
    let text = "\u{feff}one\r\ntwo\nthree\r\nfour";
    let f = fixture(text.as_bytes()).await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    let body = f.opened().await;
    has(
        &body,
        &[
            "mixed line ends",
            "Lines you do not change keep theirs.",
            "rev:0101010",
            "Commit to ",
        ],
    );
    assert_eq!(input(&body, "head"), hex(&HEAD));
    assert_eq!(input(&body, "message"), "Edit a b.txt");
    let (status, location, body) = f.save(&area(&body).replace("two", "2\n2")).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(location, Some(path("blob")));
    let sent = f.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let changed = "\u{feff}one\r\n2\r\n2\r\nthree\r\nfour";
    assert_eq!(content(&sent[0]), changed.as_bytes());
    assert_eq!(sent[0]["branch"], hex(b"main-id"));
    assert_eq!(sent[0]["head"], hex(&HEAD));
    assert_eq!(sent[0]["message"], "Edit it");
    assert_eq!(sent[0]["files"][0]["path"], "a b.txt");
    assert_eq!(sent[0]["files"][0]["action"], "replace");
    assert!(sent[0]["token"].as_str().is_some_and(|token| !token.is_empty()));
}

#[tokio::test]
async fn edit_is_offered_on_a_branch_to_a_writer_for_a_text_a_browser_gives_back() {
    let edit = format!(r#"href="{}">Edit</a>"#, path("edit").replace('/', "&#x2f;"));
    let f = fixture(b"one\r\ntwo\n").await;
    has(&page(&f.app, &path("blob"), &f.cookie).await.1, &[&edit]);

    let pinned = format!("?rev={}", hex(&sig("old")));
    let old = crate::browse_pages::tests::pinnable()
        .state
        .lock()
        .unwrap()
        .revisions
        .clone();
    f.lore.state.lock().unwrap().revisions.extend(old);
    let (status, body) = page(&f.app, &format!("{}{pinned}", path("blob")), &f.cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(">Edit</a>"), "{body}");
    let (_, body) = page(&f.app, &format!("{}{pinned}", path("edit")), &f.cookie).await;
    has(&body, &["Nothing to change here"]);
    let (status, _, body) = f.send(&format!("{}{pinned}", path("edit")), f.form(&HEAD, "x")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    f.gateway.state.lock().unwrap().actions = Some(vec!["read".to_string()]);
    assert!(!page(&f.app, &path("blob"), &f.cookie).await.1.contains(">Edit</a>"));
    let (status, body) = page(&f.app, &path("edit"), &f.cookie).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    has(&body, &["You cannot change this repository"]);
    let (status, _, body) = f.save("typed").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    has(&body, &["you need the right to write"]);
    assert_eq!(area(&body), "typed");
    assert!(f.sent().is_empty());

    let over = vec![b'a'; MAX_CHANGE_BYTES + 1];
    let cases: [(&[u8], &str); 4] = [
        (b"one\rtwo\n", "carriage return alone"),
        (b"\xff\xfe", "is not UTF-8 text"),
        (b"one\0", "is not UTF-8 text"),
        (&over, "It is over 700 KiB"),
    ];
    for (bytes, why) in cases {
        let f = fixture(bytes).await;
        assert!(
            !page(&f.app, &path("blob"), &f.cookie).await.1.contains(">Edit</a>"),
            "{why}"
        );
        let (status, body) = page(&f.app, &path("edit"), &f.cookie).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{why}");
        has(&body, &["This file cannot be edited here", why]);
        assert!(!body.contains("<textarea"), "{body}");
        let (status, _, body) = f.save("typed").await;
        assert_eq!(status, StatusCode::CONFLICT, "{why}: {body}");
        assert!(f.sent().is_empty(), "{why}");
    }
    let full = fixture(&over[1..]).await;
    assert_eq!(area(&full.opened().await).len(), MAX_CHANGE_BYTES);
}

#[tokio::test]
async fn a_picture_a_folder_and_a_path_under_a_link_are_not_edited() {
    let f = fixture(b"one\n").await;
    let picture = stored(&f.lore, "logo.png", b"text in a png\n");
    let root = vec![
        typed("docs", NodeType::Directory, 0),
        node_of("linked", [7; 32], 1),
        picture,
    ];
    f.lore.state.lock().unwrap().levels.insert(String::new(), root);
    let (_, body) = page(&f.app, &format!("/r/{REPO}/edit/logo.png"), &f.cookie).await;
    has(&body, &["This file cannot be edited here"]);
    for path in ["docs", "linked", "linked/a.txt", "none.txt"] {
        let (status, _) = page(&f.app, &format!("/r/{REPO}/edit/{path}"), &f.cookie).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn a_visitor_is_sent_to_sign_in_and_is_offered_nothing() {
    let issuer = FakeIssuer::start().await;
    let lore = lore(Vec::new());
    let file = stored(&lore, "a b.txt", b"one\n");
    let lore = rooted(lore, vec![file]);
    let public = lore.state.lock().unwrap().repositories.clone();
    lore.state.lock().unwrap().public = public;
    let (app, _, _, gateway) = anonymous_portal(&issuer, &lore, true).await;
    let (status, body) = crate::browse_pages::tests::anonymous_page(&app, &path("blob"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(">Edit</a>"), "{body}");
    let response = anonymous_get(&app, &path("edit"), None).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .starts_with("/login"));
    assert!(gateway.calls().iter().all(|c| !c.path.ends_with("/changes")));
}

#[tokio::test]
async fn a_form_without_the_sessions_token_sends_nothing() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    for csrf in ["", "csrf=wrong&"] {
        let form = format!("{csrf}branch=main&where=here&head={}&message=m&text=two", hex(&HEAD));
        let (status, _, body) = f.send(&path("edit"), form).await;
        assert_eq!((status, body.as_str()), (StatusCode::FORBIDDEN, ""));
    }
    assert!(f.sent().is_empty());
}

#[tokio::test]
async fn what_the_portal_refuses_itself_keeps_the_text_and_sends_nothing() {
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    // Bytes, not characters, count; each of these takes nine bytes of the form.
    let long = "\u{20ac}".repeat(MAX_CHANGE_BYTES / 3 + 1);
    let (status, _, body) = f.save(&long).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    has(
        &body,
        &["Not saved: the file would be 701 KiB, and up to 700 KiB can be saved here."],
    );
    assert_eq!(area(&body), long);

    let form = |head: &str, message: &str, text: &str| {
        let csrf = &f.session.csrf;
        format!("csrf={csrf}&branch=main&where=here&head={head}&message={message}&text={text}")
    };
    let head = hex(&HEAD);
    let cases = [
        (form(&head, "+", "typed"), "the revision needs a message"),
        (
            form(&head, &"m".repeat(4001), "typed"),
            "the message is over 4000 bytes",
        ),
        (form(&head, "m", "typed%00"), "a NUL character"),
        (form("", "m", "typed"), "could not be read as it was"),
        (form("zz", "m", "typed"), "could not be read as it was"),
    ];
    for (form, why) in cases {
        let (status, _, body) = f.send(&path("edit"), form).await;
        assert!(status.is_client_error(), "{why}: {status}");
        has(&body, &[why, "Your text is kept.", "typed"]);
    }
    let huge = format!("text={}", "a".repeat(super::FORM_BYTES));
    let (status, _, body) = f.send(&path("edit"), huge).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    has(&body, &["this is too much text to send"]);
    assert!(f.sent().is_empty());
}

#[tokio::test]
async fn the_largest_file_goes_through_whatever_the_form_makes_of_it() {
    let f = fixture(b"one\r\n").await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    let text = "\n".repeat(MAX_CHANGE_BYTES / 2);
    let (status, _, _) = f.save(&text).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(content(&f.sent()[0]).len(), MAX_CHANGE_BYTES);
}

#[tokio::test]
async fn a_request_too_large_for_the_gateway_is_not_sent() {
    let f = fixture(b"one\n").await;
    let gateway = crate::gateway::Gateway::new(
        &{
            let mut vars = crate::tests::complete();
            vars.insert(
                crate::config::GATEWAY_URL,
                format!("http://{}", f.gateway.serve().await),
            );
            crate::tests::load(&vars).unwrap()
        },
        crate::auth::Timeouts::DEFAULT,
    )
    .unwrap();
    let repository = crate::lore::RepositoryId::parse(REPO).unwrap();
    let action = FileAction::Replace(vec![b'a'; MAX_CHANGE_BYTES]);
    let change = Change {
        branch: "b",
        head: "h",
        message: "m",
        path: "p",
        action: &action,
    };
    let to = NewBranch {
        id: "i",
        name: "n",
        target: "t",
        title: "t",
        description: "",
    };
    let token = "t".repeat(120_000);
    let committed = gateway.commit_change("bearer", &repository, &change, &token).await;
    let proposed = gateway
        .propose_change("bearer", &repository, &change, &to, &token)
        .await;
    assert!(f.sent().is_empty());
    let why = [
        Outcome::Refused(committed.unwrap().refusal.unwrap()),
        Outcome::Proposed(proposed.unwrap().refusal.unwrap()),
    ];
    for why in why {
        let press = Press {
            kind: Kind::Edit,
            path: "p",
            on: "main",
            to: None,
        };
        let (status, told) = told_of(&why, &press);
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        has(
            &told.text[1].text,
            &["the request that carries it is too large. Your text is kept."],
        );
    }
}

#[tokio::test]
async fn a_branch_that_moved_keeps_the_text_and_is_not_written_over() {
    // The branch moved before the press, without touching the file: the next press is held to the new head.
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, r#"{"state":"committed"}"#);
    f.lore.state.lock().unwrap().branches[0].latest = Bytes::from_static(&NEXT);
    let (status, _, body) = f.save("typed\n").await;
    assert_eq!(status, StatusCode::CONFLICT);
    has(
        &body,
        &[
            "got a new revision",
            "rev:0202020",
            "Your text is kept.",
            "did not change there",
        ],
    );
    assert_eq!(area(&body), "typed\n");
    assert_eq!(input(&body, "head"), hex(&NEXT));
    assert!(f.sent().is_empty());
    let read: Vec<Bytes> = f.lore.state.lock().unwrap().trees.iter().map(asked).collect();
    assert_eq!(
        read,
        [Bytes::from_static(&HEAD), Bytes::from_static(&NEXT)],
        "the original is read at the head seen"
    );

    // It moved while the change was on its way, and the file with it: the old head stays, so no press writes over it.
    let refused = json!({ "state": "refused", "refusal": { "reason": "head_moved" } }).to_string();
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &refused);
    f.moves(b"theirs\n");
    let (status, _, body) = f.save("typed\n").await;
    assert_eq!(status, StatusCode::CONFLICT);
    has(&body, &["rev:0202020", "This file changed there too."]);
    assert_eq!(input(&body, "head"), hex(&HEAD));
    assert_eq!(area(&body), "typed\n");
    assert_eq!(f.sent().len(), 1);

    // The second of two presses finds the change of the first.
    let f = fixture(b"one\n").await;
    f.answers(StatusCode::OK, &refused);
    f.moves(b"typed\n");
    let (status, _, body) = f.save("typed\n").await;
    assert_eq!(status, StatusCode::OK);
    has(&body, &["already holds this text, at ", "rev:0202020"]);
}

fn asked(request: &lore_wire::lore::thin_client::v1::RevisionTreeRequest) -> Bytes {
    use lore_wire::lore::thin_client::v1::revision_tree_request::Query;
    match &request.query {
        Some(Query::Signature(signature)) => signature.clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_lost_answer_says_that_the_change_may_have_landed_and_where_the_branch_is() {
    let lost = [
        (StatusCode::OK, r#"{"state":"unknown"}"#),
        (StatusCode::SERVICE_UNAVAILABLE, "upstream gone"),
        (StatusCode::BAD_GATEWAY, ""),
        (StatusCode::OK, "not json"),
    ];
    for (status, answer) in lost {
        let f = fixture(b"one\n").await;
        f.answers(status, answer);
        let (status, _, body) = f.save("typed\n").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
        has(
            &body,
            &[
                "The change may have landed.",
                "rev:0101010",
                "Look before you send it again.",
            ],
        );
        assert!(!body.contains("Nothing was written"), "{answer}: {body}");
        assert_eq!(area(&body), "typed\n");
        assert_eq!(f.sent().len(), 1, "sent once");

        f.answers(status, answer);
        f.moves(b"typed\n");
        let (_, _, body) = f.save("typed\n").await;
        has(&body, &["already holds this text"]);
    }
}

#[tokio::test]
async fn each_refusal_is_told_and_keeps_the_text() {
    let f = fixture(b"one\n").await;
    let lock = json!([{ "path": "a b.txt", "owner_id": "u", "owner_handle": "Diego#0001" }]);
    let unnamed = json!([{ "path": "a b.txt", "owner_id": "u", "owner_handle": "" }]);
    let cases = [
        (
            json!({ "reason": "locked", "locks": lock }),
            "Diego#0001 holds a lock on",
        ),
        (
            json!({ "reason": "locked", "locks": unnamed }),
            "somebody else holds a lock on",
        ),
        (
            json!({ "reason": "not_allowed" }),
            "the Lore server refused the push to",
        ),
        (json!({ "reason": "token_refused" }), "sign in again"),
        (json!({ "reason": "not_found" }), "the repository or the branch is gone"),
        (
            json!({ "reason": "files", "files": [] }),
            "does not take a change of this file",
        ),
        (json!({ "reason": "too_large" }), "too large to be saved here"),
        (json!({ "reason": "not_set_up" }), "cannot change files from the portal"),
        (json!({ "reason": "busy" }), "the server is busy"),
        (json!({ "reason": "too_slow" }), "took too long"),
        (json!({ "reason": "unreachable" }), "the Lore server is not reachable"),
        (json!({ "reason": "a new one" }), "the server refused the change"),
    ];
    for (refusal, said) in cases {
        f.refuses(refusal);
        let (status, _, body) = f.save("typed\n").await;
        assert!(!status.is_success() && !status.is_redirection(), "{said}: {status}");
        has(&body, &["Not saved: ", said, "Nothing was written. Your text is kept."]);
        assert_eq!(area(&body), "typed\n", "{said}");
    }
    let statuses = [
        (
            StatusCode::FORBIDDEN,
            "lorehub: an agent may not change files in the portal",
            "An agent may not change files",
        ),
        (StatusCode::UNAUTHORIZED, "", "sign in again"),
        (StatusCode::NOT_FOUND, "", "this server does not offer it"),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "lorehub: a read took too long and nothing was changed",
            "could not prepare the change",
        ),
    ];
    for (status, answer, said) in statuses {
        f.answers(status, answer);
        let (_, _, body) = f.save("typed\n").await;
        has(&body, &[said, "Nothing was written. Your text is kept."]);
        assert_eq!(area(&body), "typed\n", "{said}");
    }
}

#[tokio::test]
async fn a_lore_server_that_does_not_answer_keeps_the_text() {
    let f = fixture(b"one\n").await;
    for method in ["BranchGet", "BranchList", "RevisionTree", "Get"] {
        f.lore.state.lock().unwrap().refuse_method = Some((method, Code::Unavailable));
        let (status, _, body) = f.save("typed\n").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{method}: {body}");
        has(&body, &["Nothing was written. Your text is kept."]);
        assert_eq!(area(&body), "typed\n", "{method}");
    }
    assert!(f.sent().is_empty());
    let (status, _, body) = f
        .send(
            &path("edit"),
            f.form(&HEAD, "typed").replace("branch=main", "branch=gone"),
        )
        .await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(area(&body), "typed", "{body}");
}
