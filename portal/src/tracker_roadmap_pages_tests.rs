//! End-to-end tests for the repository Roadmap tab `/r/{id}/roadmap`; the fixture and helpers serve the roadmap page
//! tests too (`tracker_roadmap_detail_tests.rs`).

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

pub(crate) const REPO_ID: &str = "0123456789abcdef0123456789abcdef";

pub(crate) struct Fixture {
    pub(crate) app: Router,
    pub(crate) cookie: String,
    pub(crate) csrf: String,
    pub(crate) gateway: FakeGateway,
    pub(crate) _issuer: FakeIssuer,
}

pub(crate) async fn fixture(with_public_client: bool, empty_repo: bool) -> Fixture {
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
    portal.sessions.insert(cookie.clone(), session.clone(), expires, now);
    let app = router(portal.clone()).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        app,
        cookie,
        csrf: session.csrf.clone(),
        gateway,
        _issuer: issuer,
    }
}

impl Fixture {
    pub(crate) async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }

    pub(crate) async fn get(&self, path: &str) -> Response {
        let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::empty()).unwrap()).await
    }

    pub(crate) async fn get_anon(&self, path: &str) -> Response {
        self.send(Request::get(path).body(Body::empty()).unwrap()).await
    }

    pub(crate) fn tracker_calls(&self) -> Vec<Call> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.starts_with("/tracker/"))
            .collect()
    }
}

pub(crate) async fn body(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

pub(crate) fn escaped(href: &str) -> String {
    href.replace('/', "&#x2f;")
}

pub(crate) const WRITER_ONLY: [&str; 1] = ["read"];

/// Project ASH linked to the repository, public or private; returns its id.
pub(crate) fn project(f: &Fixture, public: bool) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    let project = state.tracker.add_project("ASH", "Ashfall", public);
    state.tracker.projects[0]["repository"] = json!(REPO_ID);
    project["id"].as_str().unwrap().to_string()
}

/// A milestone of ASH with a due date (`YYYY-MM-DD`, empty for none) and a state; returns its id.
pub(crate) fn milestone(f: &Fixture, title: &str, due: &str, closed: bool) -> String {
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

/// An item of ASH in `state`, on `milestone` when given.
pub(crate) fn item(f: &Fixture, title: &str, state_name: &str, milestone: Option<&str>) {
    let mut state = f.gateway.state.lock().unwrap();
    let made = state.tracker.add_item("ASH", title, "task", state_name);
    if let Some(id) = milestone {
        state.tracker.put_on_milestone(made["key"].as_str().unwrap(), id);
    }
}

pub(crate) fn read_only(f: &Fixture) {
    f.gateway.state.lock().unwrap().tracker.projects[0]["actions"] = json!(WRITER_ONLY);
}

/// A roadmap of ASH; returns its id.
pub(crate) fn roadmap(f: &Fixture, name: &str) -> String {
    let mut state = f.gateway.state.lock().unwrap();
    let made = state.tracker.add_roadmap("ASH", name);
    made["id"].as_str().unwrap().to_string()
}

pub(crate) fn archive(f: &Fixture, roadmap: &str) {
    let mut state = f.gateway.state.lock().unwrap();
    let stored = &mut state
        .tracker
        .roadmaps
        .iter_mut()
        .find(|(_, r)| r["id"] == roadmap)
        .unwrap()
        .1;
    stored["state"] = json!("archived");
}

/// Puts `milestone` on `roadmap`.
pub(crate) fn place(f: &Fixture, milestone: &str, roadmap: &str) {
    let mut state = f.gateway.state.lock().unwrap();
    let name = state
        .tracker
        .roadmaps
        .iter()
        .find(|(_, r)| r["id"] == roadmap)
        .unwrap()
        .1["name"]
        .clone();
    let stored = &mut state
        .tracker
        .milestones
        .iter_mut()
        .find(|(_, m)| m["id"] == milestone)
        .unwrap()
        .1;
    stored["roadmap"] = json!({ "id": roadmap, "name": name });
}

fn roadmaps_url() -> String {
    format!("/r/{REPO_ID}/roadmap")
}

pub(crate) fn link(path: &str) -> String {
    escaped(&format!("/r/{REPO_ID}{path}"))
}

#[tokio::test]
async fn the_list_groups_open_and_archived_roadmaps_with_counts() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ashfall = roadmap(&f, "Ashfall 1.0");
    let live = roadmap(&f, "Live ops");
    let proto = roadmap(&f, "Prototype 2026");
    archive(&f, &proto);
    let launch = milestone(&f, "Launch", "2099-01-31", false);
    let old = milestone(&f, "Old", "2020-01-01", true);
    place(&f, &launch, &ashfall);
    place(&f, &old, &ashfall);
    item(&f, "Fog", "open", Some(&launch));
    item(&f, "Rain", "done", Some(&launch));
    item(&f, "Snow", "done", Some(&old));

    let response = f.get(&roadmaps_url()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(
        page.contains(r#"Open <span class="dim" style="font-weight: 400">2</span>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"Archived <span class="dim" style="font-weight: 400">1</span>"#),
        "{page}"
    );
    for id in [&ashfall, &live, &proto] {
        assert!(
            page.contains(&format!(
                r#"<a class="ms-title" href="{}">"#,
                link(&format!("/roadmaps/{id}"))
            )),
            "{page}"
        );
    }
    let at = |needle: &str| page.find(needle).unwrap_or_else(|| panic!("{needle}: {page}"));
    assert!(
        at("Ashfall 1.0") < at("Live ops") && at("Live ops") < at("Archived"),
        "{page}"
    );
    assert!(at("Archived") < at("Prototype 2026"), "{page}");
    assert!(
        page.contains(r#"<b>2</b> <span class="dim">· 1 open, 1 closed</span>"#),
        "{page}"
    );
    assert!(page.contains(r#"aria-label="2 of 3 done""#), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a href="{}">Launch</a> <span class="mono small">2099-01-31</span>"#,
            link(&format!("/roadmap/{launch}"))
        )),
        "{page}"
    );
    assert!(page.contains("no milestones yet"), "{page}");
    assert!(
        page.contains(r#"<span class="dim small">no milestones</span>"#),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"<a class="btn primary sm" href="{}">New roadmap</a>"#,
            link("/roadmaps/new")
        )),
        "{page}"
    );
    assert!(
        !page.contains(r#"Roadmap <span class="count">"#),
        "the tab shows no count: {page}"
    );
    assert!(page.contains(r#"<span class="cur">Roadmap</span>"#), "{page}");
    assert!(
        f.tracker_calls()
            .iter()
            .filter(|c| c.path.ends_with("/roadmaps/list"))
            .count()
            == 1,
        "one listRoadmaps call: {:?}",
        f.tracker_calls().iter().map(|c| c.path.clone()).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn not_on_a_roadmap_is_hidden_when_nothing_is_loose_and_lists_what_is() {
    let f = fixture(true, true).await;
    project(&f, true);
    let ashfall = roadmap(&f, "Ashfall 1.0");
    let launch = milestone(&f, "Launch", "", false);
    place(&f, &launch, &ashfall);
    let page = body(f.get(&roadmaps_url()).await).await;
    assert!(page.contains("Ashfall 1.0"), "{page}");
    assert!(!page.contains("Not on a roadmap"), "{page}");

    let loose = milestone(&f, "Tools pipeline", "", false);
    let page = body(f.get(&roadmaps_url()).await).await;
    assert!(page.contains("Not on a roadmap"), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="ms-title" href="{}">Tools pipeline</a>"#,
            link(&format!("/roadmap/{loose}"))
        )),
        "{page}"
    );
    assert!(page.contains("<b>0</b> open items"), "{page}");
    assert!(
        page.contains("Pick a roadmap in a milestone's Edit form to move it."),
        "{page}"
    );
    assert!(!page.contains("Existing milestones start here"), "{page}");
    assert!(!page.contains("Hidden when"), "{page}");
}

#[tokio::test]
async fn one_open_item_on_no_milestone_shows_the_panel_in_the_singular() {
    let f = fixture(true, true).await;
    project(&f, true);
    roadmap(&f, "Ashfall 1.0");
    item(&f, "Wind", "open", None);
    let page = body(f.get(&roadmaps_url()).await).await;
    assert!(page.contains("Not on a roadmap"), "{page}");
    assert!(page.contains("<b>1</b> open item</td>"), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="ms-title" href="{}">No milestone</a>"#,
            escaped(&format!("/r/{REPO_ID}/issues?q=no:milestone+state:open"))
        )),
        "{page}"
    );
}

#[tokio::test]
async fn readers_and_signed_out_callers_get_no_new_roadmap_link_and_the_public_twin() {
    let f = fixture(true, true).await;
    project(&f, true);
    roadmap(&f, "Ashfall 1.0");
    read_only(&f);

    let reader = f.get(&roadmaps_url()).await;
    assert_eq!(reader.status(), StatusCode::OK);
    let reader = body(reader).await;
    assert!(reader.contains("Ashfall 1.0"), "{reader}");
    assert!(!reader.contains("New roadmap"), "{reader}");

    let anon = f.get_anon(&roadmaps_url()).await;
    assert_eq!(anon.status(), StatusCode::OK);
    let anon = body(anon).await;
    assert!(anon.contains("Ashfall 1.0"), "{anon}");
    assert!(!anon.contains("New roadmap"), "{anon}");
    assert!(
        f.tracker_calls()
            .iter()
            .any(|c| c.path.starts_with("/tracker/public/projects/")
                && c.path.ends_with("/roadmaps/list")
                && c.bearer.is_none()),
        "the signed-out page must call publicRoadmaps without a bearer: {:?}",
        f.tracker_calls().iter().map(|c| c.path.clone()).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn no_roadmaps_is_an_empty_state_for_each_caller() {
    let f = fixture(true, true).await;
    project(&f, true);
    let writer = body(f.get(&roadmaps_url()).await).await;
    assert!(writer.contains("No roadmaps yet"), "{writer}");
    assert!(
        writer.contains(&format!(
            r#"<a class="btn sm primary" href="{}">Create the first roadmap</a>"#,
            link("/roadmaps/new")
        )),
        "{writer}"
    );
    assert!(
        !writer.contains(r#"<div class="panel-title">Not on a roadmap</div>"#),
        "{writer}"
    );

    read_only(&f);
    let reader = body(f.get(&roadmaps_url()).await).await;
    let anon = body(f.get_anon(&roadmaps_url()).await).await;
    for page in [reader, anon] {
        assert!(page.contains("No roadmaps yet"), "{page}");
        assert!(page.contains("This project has no roadmaps."), "{page}");
        assert!(!page.contains("Create the first roadmap"), "{page}");
    }
}

#[tokio::test]
async fn milestones_on_no_roadmap_stay_listed_when_the_project_has_no_roadmaps() {
    let f = fixture(true, true).await;
    project(&f, true);
    milestone(&f, "Launch", "2099-01-31", false);
    let page = body(f.get(&roadmaps_url()).await).await;
    assert!(page.contains("No roadmaps yet"), "{page}");
    assert!(page.contains("Not on a roadmap"), "{page}");
    assert!(page.contains("Launch"), "{page}");
}

#[tokio::test]
async fn a_failed_roadmaps_read_is_an_error_state_with_the_request_id() {
    let f = fixture(true, true).await;
    project(&f, true);
    roadmap(&f, "Ashfall 1.0");
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "tracker down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/roadmaps/list"));
    }
    let response = f.get(&roadmaps_url()).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let page = body(response).await;
    assert!(page.contains("Could not load the roadmaps"), "{page}");
    assert!(page.contains("req:"), "{page}");
    assert!(page.contains(r#"<span class="mono">503</span>"#), "{page}");
}

#[tokio::test]
async fn a_repository_without_a_project_and_a_private_project_signed_out_are_not_found() {
    let f = fixture(true, true).await;
    let unlinked = f.get(&roadmaps_url()).await;
    assert_eq!(unlinked.status(), StatusCode::NOT_FOUND);
    assert!(body(unlinked)
        .await
        .contains("This project does not exist, or you may not read it."));

    f.gateway
        .state
        .lock()
        .unwrap()
        .tracker
        .add_project("ASH", "Ashfall", false);
    f.gateway.state.lock().unwrap().tracker.projects[0]["repository"] = json!(REPO_ID);
    assert_eq!(f.get_anon(&roadmaps_url()).await.status(), StatusCode::NOT_FOUND);
}
