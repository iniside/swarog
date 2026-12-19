//! End-to-end tests for the Duplicates settings page `/r/{id}/settings/tracker/duplicates` and its writes.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::model::v1::{Branch, Repository};
use serde_json::json;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO_ID: &str = "0123456789abcdef0123456789abcdef";

struct Fixture {
    app: Router,
    cookie: String,
    csrf: String,
    gateway: FakeGateway,
    _issuer: FakeIssuer,
}

async fn fixture(with_public_client: bool, empty_repo: bool) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake_lore = FakeLore::default();
    if empty_repo {
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&REPO_ID[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let repo = Repository {
            id: Bytes::from(id),
            name: "ashfall-game".to_string(),
            default_branch_name: "main".to_string(),
            ..Default::default()
        };
        let main = Branch {
            id: Bytes::from_static(b"main-id"),
            name: "main".to_string(),
            ..Default::default()
        };
        let mut state = fake_lore.state.lock().unwrap();
        state.repositories = vec![repo.clone()];
        state.public = vec![repo];
        state.branches = vec![main];
    }
    if with_public_client {
        issuer.set_public(&[REPO_ID]);
    }
    let lore_addr = fake_lore.serve(None).await;
    let gateway = FakeGateway::over(&fake_lore);
    {
        let mut state = gateway.state.lock().unwrap();
        state.tracker.caller_id = USER_ID.to_string();
        state.tracker.caller_handle = HANDLE.to_string();
        state.tracker.users = vec![(USER_ID.to_string(), HANDLE.to_string())];
    }
    let gateway_addr = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{lore_addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gateway_addr}"));
    if with_public_client {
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
    let session = Session::new(USER_ID.to_string(), HANDLE.to_string(), login);
    let csrf = session.csrf.clone();
    portal.sessions.insert(cookie.clone(), session.clone(), expires, now);
    let app = router(portal.clone()).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        app,
        cookie,
        csrf,
        gateway,
        _issuer: issuer,
    }
}

impl Fixture {
    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn get(&self, path: &str) -> Response {
        let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::empty()).unwrap()).await
    }

    /// A form POST carrying the session cookie; `fields` is the urlencoded body without the CSRF token.
    async fn post(&self, path: &str, fields: &str) -> Response {
        let token = self.csrf.clone();
        self.post_raw(path, &format!("csrf={token}&{fields}")).await
    }

    async fn post_raw(&self, path: &str, form: &str) -> Response {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::from(form.to_string())).unwrap()).await
    }

    fn tracker_calls(&self) -> Vec<Call> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.starts_with("/tracker/"))
            .collect()
    }
}

async fn body(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn escaped(href: &str) -> String {
    href.replace('/', "&#x2f;")
}

const WRITER_ONLY: [&str; 1] = ["read"];
fn project(f: &Fixture) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    let project = state.tracker.add_project("ASH", "Ashfall", false);
    state.tracker.projects[0]["repository"] = json!(REPO_ID);
    project["id"].as_str().unwrap().to_string()
}

fn read_only(f: &Fixture) {
    f.gateway.state.lock().unwrap().tracker.projects[0]["actions"] = json!(WRITER_ONLY);
}

const PAGE: &str = "/r/0123456789abcdef0123456789abcdef/settings/tracker/duplicates";

/// An item of ASH; returns its key.
fn item(f: &Fixture, title: &str, kind: &str, state_name: &str) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    state.tracker.add_item("ASH", title, kind, state_name)["key"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Sets `field` of the stored item `key`.
fn set_item(f: &Fixture, key: &str, field: &str, value: serde_json::Value) {
    let mut state = f.gateway.state.lock().unwrap();
    state.tracker.items.iter_mut().find(|i| i["key"] == key).unwrap()[field] = value;
}

/// A pending pair of two fresh items (ASH-1 the older, ASH-2); returns the pair id.
fn pair(f: &Fixture) -> String {
    item(f, "Night variant looks flat", "bug", "open");
    item(f, "Frostreach night looks flat", "task", "in-progress");
    let mut state = f.gateway.state.lock().unwrap();
    state.tracker.add_pair("ASH", "ASH-1", "ASH-2", 0.42)["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn pair_state(f: &Fixture, id: &str) -> String {
    let state = f.gateway.state.lock().unwrap();
    state.tracker.pairs.iter().find(|(_, p)| p["id"] == id).unwrap().1["state"]
        .as_str()
        .unwrap()
        .to_string()
}

fn item_state(f: &Fixture, key: &str) -> String {
    let state = f.gateway.state.lock().unwrap();
    state.tracker.items.iter().find(|i| i["key"] == key).unwrap()["state"]
        .as_str()
        .unwrap()
        .to_string()
}

fn writes(f: &Fixture) -> Vec<String> {
    f.tracker_calls()
        .into_iter()
        .map(|c| c.path)
        .filter(|p| p.ends_with("/duplicates/resolve") || p.ends_with("/merge"))
        .collect()
}

#[tokio::test]
async fn an_admin_sees_each_pair_side_by_side_with_its_similarity_and_the_older_item_to_merge_into() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    let response = f.get(PAGE).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    for needle in [
        "ASH-1",
        "ASH-2",
        "Night variant looks flat",
        "Frostreach night looks flat",
        "<b>0.42</b>",
        "Merge into ASH-1",
        "Not duplicates",
        "Likely duplicates",
    ] {
        assert!(html.contains(needle), "{needle}: {html}");
    }
    assert!(!html.contains("Merge into ASH-2</a>"), "{html}");
    assert!(html.contains(&format!("data-open=\"merge-{id}\"")), "{html}");
    assert!(
        html.contains(&format!("action=\"{}\"", escaped(&format!("{PAGE}/dismiss")))),
        "{html}"
    );
    assert!(
        html.contains(&format!("action=\"{}\"", escaped(&format!("{PAGE}/later")))),
        "{html}"
    );
    assert!(html.contains(&format!("name=\"pair\" value=\"{id}\"")), "{html}");
    // The Duplicates sub-tab is current and counts the pairs.
    assert!(
        html.contains("tab on\" href=\"") && html.contains("Duplicates <span class=\"count\">1</span>"),
        "{html}"
    );
    // Merge confirmation is closed until asked for.
    assert!(!html.contains("data-opened"), "{html}");
}

#[tokio::test]
async fn a_side_shows_its_type_priority_area_and_milestone_or_none() {
    let f = fixture(false, true).await;
    project(&f);
    pair(&f);
    set_item(&f, "ASH-1", "priority", json!("later"));
    set_item(&f, "ASH-1", "area", json!("lore"));
    let ms = {
        let mut state = f.gateway.state.lock().unwrap();
        let made = state.tracker.add_milestone("ASH", "Frostreach map polish");
        let id = made["id"].as_str().unwrap().to_string();
        state.tracker.put_on_milestone("ASH-1", &id);
        id
    };
    let html = body(f.get(PAGE).await).await;
    assert!(html.contains("bug · later · lore · "), "{html}");
    assert!(
        html.contains(&format!(
            "<a href=\"{}\">Frostreach map polish</a>",
            escaped(&format!("/r/{REPO_ID}/roadmap/{ms}"))
        )),
        "{html}"
    );
    assert!(
        html.contains("task · no priority · no area · <span class=\"dim\">no milestone</span>"),
        "{html}"
    );
}

#[tokio::test]
async fn the_item_links_go_to_the_repositorys_issue_pages() {
    let f = fixture(false, true).await;
    project(&f);
    pair(&f);
    let html = body(f.get(PAGE).await).await;
    assert!(
        html.contains(&format!(
            "<a class=\"key\" href=\"{}\">ASH-1</a>",
            escaped(&format!("/r/{REPO_ID}/issues/1"))
        )),
        "{html}"
    );
    assert!(
        html.contains(&format!(
            "<a class=\"key\" href=\"{}\">ASH-2</a>",
            escaped(&format!("/r/{REPO_ID}/issues/2"))
        )),
        "{html}"
    );
}

#[tokio::test]
async fn a_project_without_pairs_shows_the_empty_state_with_the_next_run() {
    let f = fixture(false, true).await;
    project(&f);
    {
        let mut state = f.gateway.state.lock().unwrap();
        let pid = state.tracker.projects[0]["id"].as_str().unwrap().to_string();
        state
            .tracker
            .scans
            .insert(pid, ("2026-12-14T03:00:00Z".into(), "2026-12-21T03:00:00Z".into()));
    }
    let html = body(f.get(PAGE).await).await;
    assert!(html.contains("No likely duplicates"), "{html}");
    assert!(
        html.contains("The last weekly run found no pairs above the threshold. Next run"),
        "{html}"
    );
    assert!(!html.contains("Not duplicates</button>"), "{html}");
}

#[tokio::test]
async fn the_merge_dialog_opens_on_request_with_the_versions_and_a_link_to_merge_the_other_way() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    set_item(&f, "ASH-2", "version", json!(7));
    // The list is read now, so the dialog carries the versions of this read.
    let html = body(f.get(&format!("{PAGE}?confirm=merge-{id}")).await).await;
    assert!(
        html.contains(&format!("<dialog class=\"modal\" id=\"merge-{id}\""))
            && html.contains(" open data-opened=\"1\""),
        "{html}"
    );
    assert!(html.contains("Merge ASH-2 into ASH-1?"), "{html}");
    assert!(
        html.contains("name=\"from\" value=\"ASH-2\"") && html.contains("name=\"into\" value=\"ASH-1\""),
        "{html}"
    );
    assert!(
        html.contains("name=\"from_version\" value=\"7\"") && html.contains("name=\"into_version\" value=\"1\""),
        "{html}"
    );
    assert!(
        html.contains(&format!("action=\"{}\"", escaped(&format!("{PAGE}/merge")))),
        "{html}"
    );
    // Merge the other way: a link to the page asking for the other dialog.
    let back = escaped(&format!("{PAGE}?confirm=merge-{id}-back"));
    assert!(
        html.contains(&format!(
            "<a href=\"{back}\" data-open=\"merge-{id}-back\" data-close>Merge the other way</a>"
        )),
        "{html}"
    );
    // Asked for the other way: the other dialog is the open one and merges ASH-1 into ASH-2.
    let html = body(f.get(&format!("{PAGE}?confirm=merge-{id}-back")).await).await;
    assert!(html.contains("Merge ASH-1 into ASH-2?"), "{html}");
    let open: Vec<&str> = html
        .match_indices("data-opened")
        .map(|(at, _)| &html[at..at + 11])
        .collect();
    assert_eq!(open.len(), 1, "{html}");
    assert!(
        html.contains(&format!(
            "<dialog class=\"modal\" id=\"merge-{id}-back\" aria-labelledby=\"merge-{id}-back-title\" open"
        )),
        "{html}"
    );
}

#[tokio::test]
async fn a_merge_of_one_link_and_one_comment_says_are_not_is() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_comment("ASH-2", "same as ASH-1");
        let made = state.tracker.add_milestone("ASH", "Frostreach map polish");
        let ms = made["id"].as_str().unwrap().to_string();
        state.tracker.put_on_milestone("ASH-2", &ms);
    }
    let html = body(
        f.post(
            &format!("{PAGE}/merge"),
            &format!("pair={id}&from=ASH-2&into=ASH-1&from_version=1&into_version=1"),
        )
        .await,
    )
    .await;
    assert!(html.contains("its 1 link and 1 comment are on"), "{html}");
    assert!(!html.contains("comment is on"), "{html}");
}

#[tokio::test]
async fn more_pending_pairs_than_a_page_count_as_plus_on_the_scan_line_too() {
    let f = fixture(false, true).await;
    project(&f);
    pair(&f);
    {
        let mut state = f.gateway.state.lock().unwrap();
        for _ in 0..20 {
            state.tracker.add_pair("ASH", "ASH-1", "ASH-2", 0.42);
        }
        let pid = state.tracker.projects[0]["id"].as_str().unwrap().to_string();
        state
            .tracker
            .scans
            .insert(pid, ("2026-12-14T03:00:00Z".into(), "2026-12-21T03:00:00Z".into()));
    }
    let html = body(f.get(PAGE).await).await;
    assert!(html.contains("20+ pairs"), "{html}");
    assert!(html.contains("Duplicates <span class=\"count\">20+</span>"), "{html}");
}

#[tokio::test]
async fn merging_marks_the_other_item_duplicate_and_says_what_moved() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    let response = f
        .post(
            &format!("{PAGE}/merge"),
            &format!("pair={id}&from=ASH-2&into=ASH-1&from_version=1&into_version=1"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body(response).await;
    assert!(
        html.contains("Merged ASH-2 into ASH-1. ASH-2 is now duplicate; its 0 links and 0 comments are on"),
        "{html}"
    );
    assert!(!html.contains("comments is on"), "{html}");
    assert!(
        html.contains(&format!(
            "<a href=\"{}\">ASH-1</a>",
            escaped(&format!("/r/{REPO_ID}/issues/1"))
        )),
        "{html}"
    );
    assert_eq!(item_state(&f, "ASH-2"), "duplicate");
    assert_eq!(item_state(&f, "ASH-1"), "open");
    assert_eq!(pair_state(&f, &id), "merged");
    // The pair left the list.
    assert!(html.contains("No likely duplicates"), "{html}");
    let call = f
        .tracker_calls()
        .into_iter()
        .find(|c| c.path == "/tracker/items/ASH-2/merge")
        .unwrap();
    assert_eq!(call.body["into"], "ASH-1");
    assert_eq!(call.body["expected_from_version"], 1);
    assert_eq!(call.body["expected_into_version"], 1);
}

#[tokio::test]
async fn merging_the_other_way_keeps_the_newer_item() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    let response = f
        .post(
            &format!("{PAGE}/merge"),
            &format!("pair={id}&from=ASH-1&into=ASH-2&from_version=1&into_version=1"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(item_state(&f, "ASH-1"), "duplicate");
    assert_eq!(item_state(&f, "ASH-2"), "in-progress");
}

#[tokio::test]
async fn a_merge_of_an_item_that_changed_since_the_list_is_a_conflict_banner_and_changes_nothing() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    set_item(&f, "ASH-2", "version", json!(2));
    let response = f
        .post(
            &format!("{PAGE}/merge"),
            &format!("pair={id}&from=ASH-2&into=ASH-1&from_version=1&into_version=1"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body(response).await;
    assert!(
        html.contains("Conflict: ASH-2 or ASH-1 changed since this list was loaded. Reload and review the pair again."),
        "{html}"
    );
    assert!(html.contains("banner err"), "{html}");
    assert_eq!(item_state(&f, "ASH-2"), "in-progress");
    assert_eq!(pair_state(&f, &id), "pending");
    // The pair is still there to review again.
    assert!(html.contains("Merge into ASH-1"), "{html}");
}

#[tokio::test]
async fn not_duplicates_and_later_resolve_the_pair_and_go_back_to_the_list() {
    for (action, wire, state) in [("dismiss", "dismiss", "dismissed"), ("later", "later", "later")] {
        let f = fixture(false, true).await;
        project(&f);
        let id = pair(&f);
        let response = f.post(&format!("{PAGE}/{action}"), &format!("pair={id}")).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{action}");
        assert_eq!(response.headers()[header::LOCATION], PAGE, "{action}");
        assert_eq!(pair_state(&f, &id), state);
        let call = f
            .tracker_calls()
            .into_iter()
            .find(|c| c.path.ends_with("/duplicates/resolve"))
            .unwrap();
        assert_eq!(call.body["action"], wire);
        assert_eq!(call.body["pair"], id.as_str());
        let html = body(f.get(PAGE).await).await;
        assert!(html.contains("No likely duplicates"), "{action}: {html}");
    }
}

#[tokio::test]
async fn resolving_a_pair_that_is_no_longer_pending_is_a_conflict_banner() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    assert_eq!(
        f.post(&format!("{PAGE}/dismiss"), &format!("pair={id}")).await.status(),
        StatusCode::SEE_OTHER
    );
    let response = f.post(&format!("{PAGE}/later"), &format!("pair={id}")).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let html = body(response).await;
    assert!(
        html.contains("Conflict: this pair was resolved since this list was loaded."),
        "{html}"
    );
    assert_eq!(pair_state(&f, &id), "dismissed");
}

#[tokio::test]
async fn anyone_but_a_project_admin_gets_not_found_and_no_write_happens() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    read_only(&f);
    assert_eq!(f.get(PAGE).await.status(), StatusCode::NOT_FOUND);
    for (path, fields) in [
        ("dismiss", format!("pair={id}")),
        ("later", format!("pair={id}")),
        (
            "merge",
            format!("pair={id}&from=ASH-2&into=ASH-1&from_version=1&into_version=1"),
        ),
    ] {
        let response = f.post(&format!("{PAGE}/{path}"), &fields).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(writes(&f), Vec::<String>::new());
    assert_eq!(pair_state(&f, &id), "pending");
    assert_eq!(item_state(&f, "ASH-2"), "in-progress");
}

#[tokio::test]
async fn a_write_without_the_sessions_csrf_token_is_refused_before_any_call() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    for path in ["dismiss", "later", "merge"] {
        let response = f
            .post_raw(
                &format!("{PAGE}/{path}"),
                &format!("csrf=wrong&pair={id}&from=ASH-2&into=ASH-1&from_version=1&into_version=1"),
            )
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(writes(&f), Vec::<String>::new());
    assert_eq!(pair_state(&f, &id), "pending");
}

#[tokio::test]
async fn the_pair_summary_of_the_fake_is_the_modules_key_id_title_state_and_version() {
    let f = fixture(false, true).await;
    project(&f);
    let id = pair(&f);
    let state = f.gateway.state.lock().unwrap();
    let stored = state
        .tracker
        .pairs
        .iter()
        .find(|(_, p)| p["id"] == id.as_str())
        .unwrap()
        .1
        .clone();
    let stored = &state.tracker.pair_view(&stored)["lower"];
    let mut keys: Vec<&str> = stored.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["id", "key", "state", "title", "version"]);
}
