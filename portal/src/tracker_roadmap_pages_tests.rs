//! End-to-end tests for the repository Roadmap tab `/r/{id}/roadmap`.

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
    portal.sessions.insert(cookie.clone(), session.clone(), expires, now);
    let app = router(portal.clone()).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        app,
        cookie,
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

/// An item of ASH in `state`, on `milestone` when given.
fn item(f: &Fixture, title: &str, state_name: &str, milestone: Option<&str>) {
    let mut state = f.gateway.state.lock().unwrap();
    let made = state.tracker.add_item("ASH", title, "task", state_name);
    if let Some(id) = milestone {
        state.tracker.put_on_milestone(made["key"].as_str().unwrap(), id);
    }
}

fn read_only(f: &Fixture) {
    f.gateway.state.lock().unwrap().tracker.projects[0]["actions"] = json!(WRITER_ONLY);
}

fn roadmap_url() -> String {
    format!("/r/{REPO_ID}/roadmap")
}

fn link(path: &str) -> String {
    escaped(&format!("/r/{REPO_ID}{path}"))
}

#[tokio::test]
async fn the_writers_list_groups_open_and_closed_milestones_with_progress() {
    let f = fixture(true, true).await;
    project(&f, true);
    let launch = milestone(&f, "Launch", "2099-01-31", false);
    let later = milestone(&f, "Later", "", false);
    let old = milestone(&f, "Old", "2020-01-01", true);
    item(&f, "Fog", "open", Some(&launch));
    item(&f, "Rain", "done", Some(&launch));
    item(&f, "Snow", "done", Some(&old));
    item(&f, "Wind", "open", None);
    item(&f, "Hail", "open", None);

    let response = f.get(&roadmap_url()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(
        page.contains(&format!(
            r#"<a class="btn primary sm" href="{}">New milestone</a>"#,
            link("/roadmap/new")
        )),
        "{page}"
    );
    assert!(
        page.contains(r#"Open <span class="dim" style="font-weight: 400">2</span>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"Closed <span class="dim" style="font-weight: 400">1</span>"#),
        "{page}"
    );
    for id in [&launch, &later, &old] {
        assert!(
            page.contains(&format!(
                r#"<a class="ms-title" href="{}">"#,
                link(&format!("/roadmap/{id}"))
            )),
            "{page}"
        );
    }
    assert!(
        page.contains(&link("/issues/1")),
        "the top item links under the repository: {page}"
    );
    assert!(page.contains(r#"aria-label="1 of 2 done""#), "{page}");
    assert!(page.contains("<b>1</b> of 2 done"), "{page}");
    assert!(page.contains(r#"role="progressbar""#), "{page}");
    assert!(
        page.contains(&format!(
            r#"<a class="ms-title" href="{}">No milestone</a>"#,
            escaped(&format!("/r/{REPO_ID}/issues?q=no:milestone+state:open"))
        )),
        "{page}"
    );
    assert!(page.contains("<b>2</b> open items"), "{page}");
    assert!(page.contains(r#"<span class="cur">Roadmap</span>"#), "{page}");
    assert!(!page.contains("rm-strip\""), "the list view draws no strip: {page}");
}

#[tokio::test]
async fn one_unassigned_item_reads_in_the_singular() {
    let f = fixture(true, true).await;
    project(&f, true);
    milestone(&f, "Launch", "", false);
    item(&f, "Wind", "open", None);
    let page = body(f.get(&roadmap_url()).await).await;
    assert!(page.contains("<b>1</b> open item</td>"), "{page}");
}

#[tokio::test]
async fn readers_and_signed_out_callers_get_no_new_milestone_link() {
    let f = fixture(true, true).await;
    project(&f, true);
    milestone(&f, "Launch", "2099-01-31", false);
    read_only(&f);

    let reader = f.get(&roadmap_url()).await;
    assert_eq!(reader.status(), StatusCode::OK);
    let reader = body(reader).await;
    assert!(reader.contains("Launch"), "{reader}");
    assert!(!reader.contains("New milestone"), "{reader}");

    let anon = f.get_anon(&roadmap_url()).await;
    assert_eq!(anon.status(), StatusCode::OK);
    let anon = body(anon).await;
    assert!(anon.contains("Launch"), "{anon}");
    assert!(!anon.contains("New milestone"), "{anon}");
    assert!(
        f.tracker_calls()
            .iter()
            .any(|c| c.path.starts_with("/tracker/public/projects/")
                && c.path.ends_with("/milestones/list")
                && c.bearer.is_none()),
        "the signed-out page must call publicMilestones without a bearer: {:?}",
        f.tracker_calls().iter().map(|c| c.path.clone()).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn no_milestones_is_an_empty_state_for_each_caller() {
    let f = fixture(true, true).await;
    project(&f, true);
    let writer = body(f.get(&roadmap_url()).await).await;
    assert!(writer.contains("No milestones yet"), "{writer}");
    assert!(
        writer.contains(&format!(
            r#"<a class="btn sm primary" href="{}">Create the first milestone</a>"#,
            link("/roadmap/new")
        )),
        "{writer}"
    );

    read_only(&f);
    let reader = body(f.get(&roadmap_url()).await).await;
    let anon = body(f.get_anon(&roadmap_url()).await).await;
    for page in [reader, anon] {
        assert!(page.contains("No milestones yet"), "{page}");
        assert!(page.contains("This project has no milestones."), "{page}");
        assert!(!page.contains("Create the first milestone"), "{page}");
        assert!(!page.contains("New milestone"), "{page}");
    }
}

#[tokio::test]
async fn the_timeline_view_draws_the_strip_today_and_the_unplaced_foot() {
    let f = fixture(true, true).await;
    project(&f, true);
    milestone(&f, "Launch", "2099-01-31", false);
    milestone(&f, "Someday", "", false);

    let response = f.get(&format!("{}?view=timeline", roadmap_url())).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(page.contains(r#"class="rm-strip""#), "{page}");
    assert!(page.contains(r#"class="rm-today""#), "{page}");
    assert!(page.contains("Not placed (no due date)"), "{page}");
    assert!(page.contains("Someday"), "{page}");
    assert!(page.contains("31 Jan"), "{page}");
    assert!(
        !page.contains("No milestone</a>"),
        "the timeline has no list rows: {page}"
    );
}

#[tokio::test]
async fn a_failed_milestones_read_is_an_error_state_with_the_request_id() {
    let f = fixture(true, true).await;
    project(&f, true);
    milestone(&f, "Launch", "", false);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "tracker down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/milestones/list"));
    }
    let response = f.get(&roadmap_url()).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let page = body(response).await;
    assert!(page.contains("Could not load the roadmap"), "{page}");
    assert!(page.contains("req:"), "{page}");
    assert!(page.contains(r#"<span class="mono">503</span>"#), "{page}");
}

#[tokio::test]
async fn a_repository_without_a_project_and_a_private_project_signed_out_are_not_found() {
    let f = fixture(true, true).await;
    let unlinked = f.get(&roadmap_url()).await;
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
    assert_eq!(f.get_anon(&roadmap_url()).await.status(), StatusCode::NOT_FOUND);
}
