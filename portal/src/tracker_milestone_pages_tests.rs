//! End-to-end tests for the milestone page `/r/{id}/roadmap/{milestone}` and its form and writes.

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

    async fn get_anon(&self, path: &str) -> Response {
        self.send(Request::get(path).body(Body::empty()).unwrap()).await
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

/// Project ASH linked to the repository, public or private; returns its id.
fn project(f: &Fixture, public: bool) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    let project = state.tracker.add_project("ASH", "Ashfall", public);
    state.tracker.projects[0]["repository"] = json!(REPO_ID);
    project["id"].as_str().unwrap().to_string()
}

/// A milestone of ASH with a due date (`YYYY-MM-DD`, empty for none) and a state; returns its id.
fn milestone(f: &Fixture, title: &str, due: &str, closed: bool) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    let made = state.tracker.add_milestone("ASH", title);
    let id = made["id"].as_str().unwrap().to_string();
    let stored = &mut state
        .tracker
        .milestones
        .iter_mut()
        .find(|(_, m)| m["id"] == id.as_str())
        .unwrap()
        .1;
    stored["due_date"] = json!(due);
    if closed {
        stored["state"] = json!("closed");
    }
    id
}

fn read_only(f: &Fixture) {
    f.gateway.state.lock().unwrap().tracker.projects[0]["actions"] = json!(WRITER_ONLY);
}

fn page_url(id: &str) -> String {
    format!("/r/{REPO_ID}/roadmap/{id}")
}

fn link(path: &str) -> String {
    escaped(&format!("/r/{REPO_ID}{path}"))
}

/// An item of ASH in `state_name` on `milestone`; returns its key.
fn item_on(f: &Fixture, title: &str, state_name: &str, milestone: &str) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    let made = state.tracker.add_item("ASH", title, "task", state_name);
    let key = made["key"].as_str().unwrap().to_string();
    state.tracker.put_on_milestone(&key, milestone);
    key
}

/// Sets `field` of the stored milestone `id`.
fn set_milestone(f: &Fixture, id: &str, field: &str, value: serde_json::Value) {
    let mut state = f.gateway.state.lock().unwrap();
    let stored = &mut state
        .tracker
        .milestones
        .iter_mut()
        .find(|(_, m)| m["id"] == id)
        .unwrap()
        .1;
    stored[field] = value;
}

/// A plan of ASH with one done and one open step that addresses each of `keys`.
fn plan(f: &Fixture, slug: &str, title: &str, keys: &[&str]) {
    let mut state = f.gateway.state.lock().unwrap();
    state
        .tracker
        .add_document("ASH", slug, "plan", "in progress", title, "");
    state.tracker.add_doc_step("ASH", slug, json!({ "state": "done" }));
    state.tracker.add_doc_step("ASH", slug, json!({ "state": "open" }));
    for key in keys {
        state.tracker.links.push(json!({
            "from": slug, "kind": "addresses", "to_kind": "item", "to": key, "source": "manual",
            "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T12:00:00Z",
        }));
    }
}

/// One history entry of item `key`.
fn history(f: &Fixture, key: &str, actor: &str, on_behalf_of: &str, model: &str, at: &str, changes: serde_json::Value) {
    let mut state = f.gateway.state.lock().unwrap();
    let entries = state.tracker.history.entry(key.to_string()).or_default();
    let version = entries.len() as i64 + 2;
    entries.push(json!({
        "version": version, "actor": actor, "on_behalf_of": on_behalf_of, "model": model, "at": at,
        "reason": "update", "changes": changes,
    }));
}

/// One row of the milestone's own history.
fn own_history(f: &Fixture, id: &str, at: &str, changes: serde_json::Value) {
    let mut state = f.gateway.state.lock().unwrap();
    state
        .tracker
        .milestone_activity
        .entry(id.to_string())
        .or_default()
        .push(json!({
            "item": "", "actor": "ana", "on_behalf_of": "", "model": "", "at": at, "changes": changes,
        }));
}

fn calls_to(f: &Fixture, suffix: &str) -> Vec<Call> {
    f.tracker_calls()
        .into_iter()
        .filter(|c| c.path.ends_with(suffix))
        .collect()
}

fn location(response: &Response) -> String {
    response.headers()[header::LOCATION].to_str().unwrap().to_string()
}

fn ref_of(id: &str) -> serde_json::Value {
    json!({ "id": id, "title": "Launch" })
}

#[path = "tracker_item_milestone_tests.rs"]
mod item_milestone;

#[tokio::test]
async fn the_items_group_by_state_with_counts_and_the_uncounted_foot() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "2099-01-31", false);
    item_on(&f, "Fog", "in-progress", &launch);
    item_on(&f, "Rain", "done", &launch);
    item_on(&f, "Snow", "done", &launch);
    item_on(&f, "Hail", "open", &launch);
    item_on(&f, "Wind", "open", &launch);
    item_on(&f, "Sleet", "needs-check", &launch);
    item_on(&f, "Frost", "obsolete", &launch);
    set_milestone(&f, &launch, "description", json!("Ship **beta** soon"));

    let response = f.get(&page_url(&launch)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(
        page.contains(r#"<details class="sec" open><summary>In progress <span class="count">1</span>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<details class="sec" open><summary>Open <span class="count">2</span>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<details class="sec"><summary>Done <span class="count">2</span>"#),
        "Done is closed: {page}"
    );
    assert!(page.contains("Blocked, needs decision, needs check <span"), "{page}");
    assert!(page.contains(r#"aria-label="2 of 6 done""#), "{page}");
    assert!(page.contains("<strong>beta</strong>"), "{page}");
    assert!(page.contains("Not counted in the total: 1 obsolete ("), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="mono" href="{}">"#,
            link("/issues?q=milestone%3A%22Launch%22")
        )),
        "{page}"
    );
    assert!(page.contains(&link("/issues/1")), "{page}");
}

#[tokio::test]
async fn empty_groups_are_omitted() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    item_on(&f, "Fog", "open", &launch);
    let page = body(f.get(&page_url(&launch)).await).await;
    assert!(page.contains("<summary>Open "), "{page}");
    assert!(!page.contains("<summary>In progress"), "{page}");
    assert!(!page.contains("<summary>Done"), "{page}");
    assert!(!page.contains("Blocked, needs decision"), "{page}");
    assert!(!page.contains("Not counted in the total"), "{page}");

    let empty = milestone(&f, "Empty", "", false);
    let page = body(f.get(&page_url(&empty)).await).await;
    assert!(page.contains("No items counted on this milestone yet."), "{page}");
}

#[tokio::test]
async fn linked_plans_show_progress_status_and_addressed_items() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    let one = item_on(&f, "Fog", "open", &launch);
    let two = item_on(&f, "Rain", "open", &launch);
    plan(&f, "launch-plan", "Launch plan", &[&one, &two]);

    let page = body(f.get(&page_url(&launch)).await).await;
    assert!(
        page.contains(&format!(
            r#"<a class="ms-title grow" href="{}">Launch plan</a>"#,
            link("/docs/launch-plan")
        )),
        "{page}"
    );
    assert!(page.contains(r#"<span class="mono small">1/2</span>"#), "{page}");
    assert!(
        page.contains(r#"<span class="badge accent">in progress</span>"#),
        "{page}"
    );
    assert!(page.contains("addresses ASH-1, ASH-2"), "{page}");
    assert!(!page.contains("No plan addresses"), "{page}");

    let other = milestone(&f, "Other", "", false);
    let page = body(f.get(&page_url(&other)).await).await;
    assert!(page.contains("No plan addresses an item on this milestone."), "{page}");
}

#[tokio::test]
async fn activity_sentences_name_items_the_milestone_and_the_actor() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    let fog = item_on(&f, "Fog", "open", &launch);
    let rain = item_on(&f, "Rain", "open", &launch);
    own_history(
        &f,
        &launch,
        "2026-12-10T08:00:00Z",
        json!({ "title": [null, "Launch"] }),
    );
    own_history(
        &f,
        &launch,
        "2026-12-10T08:10:00Z",
        json!({ "due_date": ["", "2099-02-01"] }),
    );
    own_history(
        &f,
        &launch,
        "2026-12-10T08:20:00Z",
        json!({ "state": ["open", "closed"] }),
    );
    own_history(
        &f,
        &launch,
        "2026-12-10T08:30:00Z",
        json!({ "state": ["closed", "open"] }),
    );
    own_history(
        &f,
        &launch,
        "2026-12-10T08:40:00Z",
        json!({ "description": ["", "Ship it"] }),
    );
    history(
        &f,
        &fog,
        "ana",
        "",
        "",
        "2026-12-10T09:00:00Z",
        json!({ "milestone": [null, ref_of(&launch)] }),
    );
    history(
        &f,
        &fog,
        "ana",
        "",
        "",
        "2026-12-10T09:10:00Z",
        json!({ "milestone": [ref_of(&launch), ref_of("elsewhere")] }),
    );
    history(
        &f,
        &fog,
        "ana",
        "",
        "",
        "2026-12-10T09:20:00Z",
        json!({ "state": ["open", "done"] }),
    );
    history(
        &f,
        &rain,
        "bot",
        "ana",
        "claude-sonnet-5-5",
        "2026-12-10T09:30:00Z",
        json!({ "milestone": [null, ref_of(&launch)] }),
    );

    let page = body(f.get(&page_url(&launch)).await).await;
    let key = |k: &str| {
        format!(
            r#"<a class="key" href="{}">{k}</a>"#,
            link(&format!("/issues/{}", &k[4..]))
        )
    };
    assert!(page.contains(&format!("added {}", key(&fog))), "{page}");
    assert!(page.contains(&format!("removed {}", key(&fog))), "{page}");
    assert!(page.contains(&format!("moved {} to done", key(&fog))), "{page}");
    assert!(page.contains("created the milestone"), "{page}");
    assert!(
        page.contains(
            r#"changed the due date from <span class="mono">none</span> to <span class="mono">2099-02-01</span>"#
        ),
        "{page}"
    );
    assert!(page.contains("closed the milestone"), "{page}");
    assert!(page.contains("reopened the milestone"), "{page}");
    assert!(page.contains("changed the description"), "{page}");
    assert!(page.contains(r#"<span class="badge plain">agent</span>"#), "{page}");
    assert!(
        page.contains(r#"<span class="dim mono small">claude-sonnet-5-5</span>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"<span class="dim small">on behalf of</span> <span class="mono">ana</span>"#),
        "{page}"
    );
    assert!(page.contains(r#"<span class="mono">bot</span>"#), "{page}");
    assert!(!page.contains("No activity yet."), "{page}");
}

#[tokio::test]
async fn the_manage_panel_is_for_writers_only_and_a_closed_milestone_offers_reopen() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    let old = milestone(&f, "Old", "", true);
    item_on(&f, "Fog", "open", &launch);

    let page = body(f.get(&page_url(&launch)).await).await;
    assert!(page.contains(r#"<div class="panel-title">Manage</div>"#), "{page}");
    assert!(page.contains("Close milestone</button>"), "{page}");
    assert!(!page.contains("Reopen milestone"), "{page}");
    assert!(
        page.contains(&format!(r#"action="{}""#, link(&format!("/roadmap/{launch}/delete")))),
        "{page}"
    );
    assert!(page.contains(&format!(r#"name="csrf" value="{}""#, f.csrf)), "{page}");
    assert!(page.contains(r#"name="expected_version" value="1""#), "{page}");
    assert!(page.contains("its 1 items"), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="btn" href="{}">Edit</a>"#,
            link(&format!("/roadmap/{launch}/edit"))
        )),
        "{page}"
    );

    let page = body(f.get(&page_url(&old)).await).await;
    assert!(page.contains("Reopen milestone</button>"), "{page}");
    assert!(!page.contains("Close milestone"), "{page}");
    assert!(page.contains(r#"<span class="badge plain">closed</span>"#), "{page}");

    read_only(&f);
    let page = body(f.get(&page_url(&launch)).await).await;
    assert!(!page.contains(r#"<div class="panel-title">Manage</div>"#), "{page}");
    assert!(!page.contains(">Edit</a>"), "{page}");

    let before = f.tracker_calls().len();
    let response = f.get_anon(&page_url(&launch)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(!page.contains(r#"<div class="panel-title">Manage</div>"#), "{page}");
    assert!(!page.contains(">Edit</a>"), "{page}");
    let anonymous: Vec<Call> = f.tracker_calls().into_iter().skip(before).collect();
    let get = anonymous
        .iter()
        .find(|c| c.path.ends_with("/milestones/get"))
        .expect("the milestone is read");
    assert!(get.path.starts_with("/tracker/public/projects/"), "{get:?}");
    assert_eq!(get.bearer, None, "{get:?}");
}

#[tokio::test]
async fn unknown_and_malformed_ids_are_not_found() {
    let f = fixture(true, true).await;
    project(&f, true);
    milestone(&f, "Launch", "", false);
    for id in ["00000000-0000-4000-8000-000000000999", "nope"] {
        let response = f.get(&page_url(id)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{id}");
        assert!(body(response)
            .await
            .contains("This project does not exist, or you may not read it."));
        assert_eq!(
            f.get(&format!("{}/edit", page_url(id))).await.status(),
            StatusCode::NOT_FOUND,
            "{id}"
        );
    }
}

#[tokio::test]
async fn a_title_with_a_double_quote_is_not_filtered_and_the_page_says_so() {
    let f = fixture(true, true).await;
    project(&f, true);
    let quoted = milestone(&f, "The \"Big\" one", "", false);
    let response = f.get(&page_url(&quoted)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(page.contains("title has a double quote"), "{page}");
    assert!(calls_to(&f, "/items/list").is_empty(), "{:?}", f.tracker_calls());
    assert!(!page.contains("opens it filtered"), "{page}");
}

#[tokio::test]
async fn the_new_form_creates_a_milestone_and_goes_to_its_page() {
    let f = fixture(true, true).await;
    project(&f, true);
    let page = body(f.get(&format!("/r/{REPO_ID}/roadmap/new")).await).await;
    assert!(page.contains(r#"name="title""#), "{page}");
    assert!(page.contains("Create milestone"), "{page}");

    let response = f
        .post(
            &format!("/r/{REPO_ID}/roadmap/new"),
            "title=Beta+launch&description=Some+notes&due_date=2099-03-01",
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let made = f.gateway.state.lock().unwrap().tracker.milestones[0].1.clone();
    assert_eq!(made["title"], "Beta launch");
    assert_eq!(
        location(&response),
        format!("/r/{REPO_ID}/roadmap/{}", made["id"].as_str().unwrap())
    );
    let calls = calls_to(&f, "/milestones");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].method, "POST");
    assert_eq!(calls[0].body["title"], "Beta launch");
    assert_eq!(calls[0].body["description"], "Some notes");
    assert_eq!(calls[0].body["due_date"], "2099-03-01");
}

#[tokio::test]
async fn the_edit_form_sends_only_what_changed_and_clears_what_was_emptied() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "2099-01-31", false);
    set_milestone(&f, &launch, "description", json!("Notes"));
    let edit = format!("/r/{REPO_ID}/roadmap/{launch}/edit");
    let page = body(f.get(&edit).await).await;
    assert!(page.contains(r#"value="Launch""#), "{page}");
    assert!(page.contains("Save changes"), "{page}");
    assert!(page.contains("expected version 1"), "{page}");

    let response = f
        .post(
            &edit,
            "expected_version=1&title=Renamed&description=Notes&due_date=2099-01-31",
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/r/{REPO_ID}/roadmap/{launch}"));
    let calls = calls_to(&f, "/milestones/edit");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].body["title"], "Renamed");
    assert_eq!(calls[0].body["expected_version"], 1);
    for field in ["description", "due_date"] {
        assert!(
            calls[0]
                .body
                .get(field)
                .is_none_or(|v| v.as_str().unwrap_or("").is_empty()),
            "{field} is not sent: {:?}",
            calls[0].body
        );
    }

    let response = f
        .post(&edit, "expected_version=2&title=Renamed&description=&due_date=")
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let calls = calls_to(&f, "/milestones/edit");
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[1].body["clear"], json!(["description", "due_date"]));
}

#[tokio::test]
async fn an_unchanged_edit_redirects_without_a_call() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "2099-01-31", false);
    let response = f
        .post(
            &format!("/r/{REPO_ID}/roadmap/{launch}/edit"),
            "expected_version=1&title=Launch&description=&due_date=2099-01-31",
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/r/{REPO_ID}/roadmap/{launch}"));
    assert!(calls_to(&f, "/milestones/edit").is_empty());
}

#[tokio::test]
async fn close_reopen_and_delete_each_make_their_call_and_delete_clears_the_items_link() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    let key = item_on(&f, "Fog", "open", &launch);
    let base = format!("/r/{REPO_ID}/roadmap/{launch}");

    let response = f.post(&format!("{base}/close"), "expected_version=1").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), base);
    let calls = calls_to(&f, "/milestones/state");
    assert_eq!(calls[0].body["state"], "closed");
    assert_eq!(calls[0].body["expected_version"], 1);
    assert_eq!(calls[0].body["milestone"], launch.as_str());

    let response = f.post(&format!("{base}/reopen"), "expected_version=2").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let calls = calls_to(&f, "/milestones/state");
    assert_eq!(calls[1].body["state"], "open");
    assert_eq!(calls[1].body["expected_version"], 2);

    let response = f.post(&format!("{base}/delete"), "expected_version=3").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/r/{REPO_ID}/roadmap"));
    let calls = calls_to(&f, "/milestones/delete");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].body["expected_version"], 3);
    let state = f.gateway.state.lock().unwrap();
    assert!(state.tracker.milestones.is_empty());
    assert!(
        !state
            .tracker
            .links
            .iter()
            .any(|l| l["kind"] == "milestone" && l["from"] == key.as_str()),
        "the item's milestone link is cleared"
    );
}

#[tokio::test]
async fn a_missing_or_wrong_csrf_token_is_forbidden_with_no_call() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    let base = format!("/r/{REPO_ID}/roadmap");
    for path in [
        format!("{base}/new"),
        format!("{base}/{launch}/edit"),
        format!("{base}/{launch}/close"),
        format!("{base}/{launch}/reopen"),
        format!("{base}/{launch}/delete"),
    ] {
        let missing = f.post_raw(&path, "expected_version=1&title=X").await;
        assert_eq!(missing.status(), StatusCode::FORBIDDEN, "{path}");
        let wrong = f.post_raw(&path, "csrf=nope&expected_version=1&title=X").await;
        assert_eq!(wrong.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert!(f.tracker_calls().is_empty(), "{:?}", f.tracker_calls());
}

#[tokio::test]
async fn an_empty_title_is_refused_on_the_form_without_a_call() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    for (path, fields) in [
        (format!("/r/{REPO_ID}/roadmap/new"), "title=+++&description=&due_date="),
        (
            format!("/r/{REPO_ID}/roadmap/{launch}/edit"),
            "expected_version=1&title=+++&description=&due_date=",
        ),
    ] {
        let response = f.post(&path, fields).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        let page = body(response).await;
        assert!(page.contains("Enter a title."), "{page}");
        assert!(page.contains(r#"aria-invalid="true""#), "{page}");
    }
    assert!(calls_to(&f, "/milestones").is_empty());
    assert!(calls_to(&f, "/milestones/edit").is_empty());
}

#[tokio::test]
async fn a_taken_title_is_refused_whatever_its_case() {
    let f = fixture(true, true).await;
    project(&f, true);
    milestone(&f, "Launch", "", false);
    let other = milestone(&f, "Other", "", false);
    let sentence = r#"ASH already has a milestone named &quot;launch&quot;. Pick another title."#;

    let response = f
        .post(
            &format!("/r/{REPO_ID}/roadmap/new"),
            "title=launch&description=&due_date=",
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(page.contains(sentence), "{page}");
    assert!(page.contains(r#"aria-invalid="true""#), "{page}");

    let response = f
        .post(
            &format!("/r/{REPO_ID}/roadmap/{other}/edit"),
            "expected_version=1&title=launch&description=&due_date=",
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(body(response).await.contains(sentence));
    assert_eq!(f.gateway.state.lock().unwrap().tracker.milestones.len(), 2);
}

#[tokio::test]
async fn a_stale_version_is_a_conflict_that_names_both_versions_and_offers_a_reload() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    set_milestone(&f, &launch, "version", json!(2));
    let edit = format!("/r/{REPO_ID}/roadmap/{launch}/edit");
    let response = f
        .post(&edit, "expected_version=1&title=Renamed&description=&due_date=")
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(page.contains("you saw version 1, it is now version 2"), "{page}");
    assert!(
        page.contains(&format!(r#"<a href="{}">Reload</a>"#, escaped(&edit))),
        "{page}"
    );

    let response = f
        .post(&format!("/r/{REPO_ID}/roadmap/{launch}/close"), "expected_version=1")
        .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(page.contains("you saw version 1, it is now version 2"), "{page}");
    assert_eq!(f.gateway.state.lock().unwrap().tracker.milestones[0].1["state"], "open");
}

#[tokio::test]
async fn a_reader_is_refused_with_the_forbidden_banner() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    read_only(&f);
    let response = f
        .post(&format!("/r/{REPO_ID}/roadmap/{launch}/close"), "expected_version=1")
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let page = body(response).await;
    assert!(
        page.contains("Forbidden: you need write access to ASH to change its milestones."),
        "{page}"
    );
    let response = f
        .post(
            &format!("/r/{REPO_ID}/roadmap/new"),
            "title=Beta&description=&due_date=",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(body(response).await.contains("Forbidden: you need write access to ASH"));
    assert_eq!(f.gateway.state.lock().unwrap().tracker.milestones.len(), 1);
}

#[tokio::test]
async fn an_item_of_a_private_project_shows_in_the_signed_in_activity_only() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    let secret = {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("PRV", "Private", false);
        let made = state.tracker.add_item("PRV", "Hidden", "task", "open");
        let key = made["key"].as_str().unwrap().to_string();
        state.tracker.put_on_milestone(&key, &launch);
        key
    };
    history(
        &f,
        &secret,
        "ana",
        "",
        "",
        "2026-12-10T09:00:00Z",
        json!({ "milestone": [null, ref_of(&launch)] }),
    );

    let signed_in = body(f.get(&page_url(&launch)).await).await;
    assert!(signed_in.contains(&format!(">{secret}</a>")), "{signed_in}");
    let anonymous = body(f.get_anon(&page_url(&launch)).await).await;
    assert!(!anonymous.contains(&secret), "{anonymous}");
    assert!(anonymous.contains("No activity yet."), "{anonymous}");
}

#[tokio::test]
async fn a_creation_row_reads_as_the_creation_alone() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    // The module's create row: every field, with no old value.
    own_history(
        &f,
        &launch,
        "2026-12-10T08:00:00Z",
        json!({
            "title": [null, "Launch"], "description": [null, "the first"],
            "due_date": [null, "2028-02-29"], "state": [null, "open"],
        }),
    );
    let page = body(f.get(&page_url(&launch)).await).await;
    assert!(page.contains("created the milestone"), "{page}");
    assert!(!page.contains("reopened the milestone"), "{page}");
    assert!(!page.contains("changed the description"), "{page}");
    assert!(!page.contains("changed the due date"), "{page}");
}

#[tokio::test]
async fn a_reader_opening_the_new_or_edit_form_gets_the_forbidden_banner_without_the_form() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    let page = body(f.get(&format!("/r/{REPO_ID}/roadmap/new")).await).await;
    assert!(page.contains("Create milestone"), "{page}");
    read_only(&f);
    for url in [
        format!("/r/{REPO_ID}/roadmap/new"),
        format!("{}/edit", page_url(&launch)),
    ] {
        let response = f.get(&url).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{url}");
        let page = body(response).await;
        assert!(
            page.contains("Forbidden: you need write access to ASH to change its milestones."),
            "{page}"
        );
        assert!(!page.contains(r#"name="title""#), "{page}");
        assert!(
            !page.contains("Create milestone") && !page.contains("Save changes"),
            "{page}"
        );
    }
}

#[tokio::test]
async fn more_items_than_were_read_show_a_count_that_does_not_understate() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "", false);
    {
        let mut state = f.gateway.state.lock().unwrap();
        for n in 0..501 {
            let made = state.tracker.add_item("ASH", &format!("Item {n}"), "task", "open");
            let key = made["key"].as_str().unwrap().to_string();
            state.tracker.put_on_milestone(&key, &launch);
        }
    }
    let page = body(f.get(&page_url(&launch)).await).await;
    assert!(page.contains("500+ on this milestone"), "{page}");
    assert!(page.contains("its 500+ items"), "{page}");
}
