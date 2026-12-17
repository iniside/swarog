//! End-to-end tests for `/tracker`, `/tracker/new`, `/tracker/my-agents`, and `/tracker/my-agents/release`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use serde_json::json;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, USER_ID};
use crate::gateway::tracker_types::DEFAULT_PAGE_LIMIT;
use crate::lore::fake_lore::FakeLore;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

struct Fixture {
    app: Router,
    cookie: String,
    session: Arc<Session>,
    gateway: FakeGateway,
    _issuer: FakeIssuer,
}

async fn fixture(with_public_client: bool) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake_lore = FakeLore::default();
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
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        app,
        cookie,
        session,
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

    async fn post(&self, path: &str, form: &str) -> Response {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::from(form.to_string())).unwrap()).await
    }

    async fn post_anon(&self, path: &str, form: &str) -> Response {
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.send(request.body(Body::from(form.to_string())).unwrap()).await
    }

    fn signed(&self, form: &str) -> String {
        format!("csrf={}&{form}", self.session.csrf)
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

fn location(response: &Response) -> &str {
    response.headers().get(header::LOCATION).unwrap().to_str().unwrap()
}

fn escaped(href: &str) -> String {
    href.replace('/', "&#x2f;")
}

fn pager_next(page: &str) -> String {
    let pager = page
        .split(r#"<div class="pager">"#)
        .nth(1)
        .unwrap_or_else(|| panic!("expected pager: {page}"));
    pager
        .split(r#"<a class="btn sm" href=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_else(|| panic!("expected Next link in pager: {pager}"))
        .replace("&amp;", "&")
        .replace("&#x2f;", "/")
}

fn encoded(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

#[tokio::test]
async fn anonymous_tracker_works_without_public_client_and_hides_private_projects() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_project("SECRET", "Internal Tools", false);
    }

    let response = f.get_anon("/tracker").await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(page.contains(r#"class="nav-item active" href="/tracker""#), "{page}");
    assert!(
        !page.contains(r#"href="/tracker/my-agents""#),
        "anonymous hides My active agents nav: {page}"
    );
    assert!(
        !page.contains(r#"href="/tracker/new""#),
        "anonymous hides New project button: {page}"
    );
    assert!(
        page.contains(&format!(r#"<a class="key" href="{}">ASH</a>"#, escaped("/t/ASH"))) && page.contains("Ashfall"),
        "{page}"
    );
    assert!(
        !page.contains("SECRET") && !page.contains("Internal Tools"),
        "private project leaked: {page}"
    );

    let calls = f.tracker_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/tracker/public/projects/list");
    assert!(
        calls[0].bearer.is_none(),
        "anonymous read must not send bearer: {calls:?}"
    );
}

#[tokio::test]
async fn signed_in_tracker_lists_readable_projects_and_paginates() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        let total = usize::try_from(DEFAULT_PAGE_LIMIT).unwrap() + 1;
        for i in 0..total {
            let key = format!(
                "P{}{}",
                (b'A' + (i / 26) as u8) as char,
                (b'A' + (i % 26) as u8) as char
            );
            state.tracker.add_project(&key, &format!("Project {i}"), i % 2 == 0);
        }
        state.tracker.add_project("HIDDEN", "Hidden", false);
        state.tracker.unreadable.push("HIDDEN".to_string());
    }

    let response = f.get("/tracker").await;
    assert_eq!(response.status(), StatusCode::OK);
    let page1 = body(response).await;
    assert!(page1.contains(r#"class="nav-item active" href="/tracker""#), "{page1}");
    assert!(page1.contains(r#"href="/tracker/my-agents""#), "{page1}");
    assert!(page1.contains(r#"href="/tracker/new""#), "{page1}");
    assert!(page1.contains("PAA") && !page1.contains("HIDDEN"), "{page1}");
    assert!(page1.contains("Your actions"), "{page1}");

    let next_href = pager_next(&page1);
    assert!(next_href.starts_with("/tracker?cursor="), "{next_href}");

    let response2 = f.get(&next_href).await;
    assert_eq!(response2.status(), StatusCode::OK);
    let page2 = body(response2).await;
    assert!(page2.contains("PBY"), "{page2}");
    assert!(
        page2.contains(&format!(
            r#"<a class="btn sm" href="{}">Previous</a>"#,
            escaped("/tracker")
        )),
        "{page2}"
    );

    let calls = f.tracker_calls();
    assert!(
        calls
            .iter()
            .all(|c| c.path == "/tracker/projects/list" && c.bearer.is_some()),
        "{calls:?}"
    );
}

#[tokio::test]
async fn new_project_requires_session_and_csrf_and_surfaces_refusals_with_preserved_inputs() {
    let f = fixture(true).await;

    let anon_get = f.get_anon("/tracker/new").await;
    assert_eq!(anon_get.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon_get), "/login?next=%2Ftracker%2Fnew");

    let anon_post = f
        .post_anon("/tracker/new", "key=ASH&name=Ashfall&visibility=private")
        .await;
    assert_eq!(anon_post.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon_post), "/login?next=%2Ftracker%2Fnew");

    let get_res = f.get("/tracker/new").await;
    assert_eq!(get_res.status(), StatusCode::OK);
    let get_page = body(get_res).await;
    assert!(
        get_page.contains(r#"<form class="form" method="post" action="/tracker/new">"#),
        "{get_page}"
    );
    assert!(
        get_page.contains(&format!(r#"name="csrf" value="{}""#, f.session.csrf)),
        "{get_page}"
    );

    let no_csrf = f.post("/tracker/new", "key=ASH&name=Ashfall&visibility=private").await;
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
    assert!(
        f.tracker_calls().iter().all(|c| c.path != "/tracker/projects"),
        "CSRF refusal must precede tracker.create"
    );

    let invalid = f
        .post(
            "/tracker/new",
            &f.signed("key=bad&name=Ashfall&description=Keep+me&visibility=public"),
        )
        .await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    let invalid_page = body(invalid).await;
    assert!(
        invalid_page.contains("key: 2 to 10 ASCII uppercase letters"),
        "{invalid_page}"
    );
    assert!(invalid_page.contains(r#"value="bad""#), "{invalid_page}");
    assert!(invalid_page.contains(r#"value="Ashfall""#), "{invalid_page}");
    assert!(invalid_page.contains(">Keep me</textarea>"), "{invalid_page}");
    assert!(invalid_page.contains(r#"value="public" checked"#), "{invalid_page}");

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Existing", false);
    }
    let conflict = f
        .post(
            "/tracker/new",
            &f.signed("key=ASH&name=Dup&description=Desc&visibility=private"),
        )
        .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let conflict_page = body(conflict).await;
    assert!(conflict_page.contains("project key already exists"), "{conflict_page}");
    assert!(
        conflict_page.contains(r#"value="ASH""#) && conflict_page.contains(r#"value="Dup""#),
        "{conflict_page}"
    );

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.can_create_project = false;
    }
    let forbidden = f
        .post(
            "/tracker/new",
            &f.signed("key=NEWP&name=New&description=&visibility=private"),
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    assert!(body(forbidden).await.contains("missing create-project"));

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.can_create_project = true;
    }
    let ok = f
        .post(
            "/tracker/new",
            &f.signed("key=NEWP&name=New+Project&description=Hello&visibility=public"),
        )
        .await;
    assert_eq!(ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&ok), "/t/NEWP");
    let created_calls: Vec<_> = f
        .tracker_calls()
        .into_iter()
        .filter(|c| c.path == "/tracker/projects")
        .collect();
    assert_eq!(
        created_calls.last().unwrap().body,
        json!({
            "key": "NEWP",
            "name": "New Project",
            "description": "Hello",
            "public": true,
            "repository": "",
        })
    );
}

#[tokio::test]
async fn my_agents_requires_session_lists_claims_with_pagination_and_releases() {
    let f = fixture(true).await;

    let anon = f.get_anon("/tracker/my-agents").await;
    assert_eq!(anon.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon), "/login?next=%2Ftracker%2Fmy-agents");

    let anon_release = f.post_anon("/tracker/my-agents/release", "key=ASH-1").await;
    assert_eq!(anon_release.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon_release), "/login?next=%2Ftracker%2Fmy-agents%2Frelease");

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        let total = usize::try_from(DEFAULT_PAGE_LIMIT).unwrap() + 1;
        for i in 0..total {
            let item = state
                .tracker
                .add_item("ASH", &format!("Claimed item {i}"), "bug", "in-progress");
            let key = item["key"].as_str().unwrap().to_string();
            let last = state.tracker.items.iter_mut().find(|it| it["key"] == key).unwrap();
            last["claimed_by"] = json!("Build helper#1001");
            last["claimed_for"] = json!(HANDLE);
            last["claim_model"] = json!("claude-opus-5");
            last["claim_expires_at"] = json!(if i == 0 {
                "2020-01-01T12:00:00Z"
            } else {
                "2099-01-01T16:40:00Z"
            });
        }
    }

    let response = f.get("/tracker/my-agents").await;
    assert_eq!(response.status(), StatusCode::OK);
    let page1 = body(response).await;
    assert!(
        page1.contains(r#"class="nav-item active" href="/tracker/my-agents""#),
        "{page1}"
    );
    assert!(page1.contains(r#"href="/agents">My agents</a>"#), "{page1}");
    assert!(
        page1.contains(&format!(r#"href="{}">ASH</a>"#, escaped("/t/ASH"))),
        "{page1}"
    );
    assert!(
        page1.contains(&format!(r#"href="{}">ASH-1</a>"#, escaped("/t/ASH/i/ASH-1"))),
        "{page1}"
    );
    assert!(page1.contains("Claimed item 0"), "{page1}");
    assert!(page1.contains("Build helper#1001"), "{page1}");
    assert!(page1.contains("claude-opus-5"), "{page1}");
    assert!(page1.contains(r#"<span class="badge warn">lapsed</span>"#), "{page1}");
    assert!(
        page1.contains(r#"<button class="btn sm danger-ghost" type="submit">Release</button>"#),
        "{page1}"
    );
    assert!(!page1.contains(">Renew<"), "Q6 omits Renew button: {page1}");

    let agents_page = body(f.get("/agents").await).await;
    assert!(agents_page.contains(r#"href="/tracker/my-agents""#), "{agents_page}");

    let next_href = pager_next(&page1);
    assert!(next_href.starts_with("/tracker/my-agents?cursor="), "{next_href}");

    let page2 = body(f.get(&next_href).await).await;
    assert!(page2.contains("ASH-51") && page2.contains("Claimed item 50"), "{page2}");
    assert!(
        page2.contains(&format!(
            r#"<a class="btn sm" href="{}">Previous</a>"#,
            escaped("/tracker/my-agents")
        )),
        "{page2}"
    );

    let no_csrf = f
        .post("/tracker/my-agents/release", "key=ASH-1&back=/tracker/my-agents")
        .await;
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
    assert!(
        f.tracker_calls().iter().all(|c| !c.path.ends_with("/unclaim")),
        "CSRF refusal must precede tracker.unclaim"
    );

    let ok_release = f
        .post(
            "/tracker/my-agents/release",
            &f.signed(&format!("key=ASH-1&back={}", encoded("/tracker/my-agents"))),
        )
        .await;
    assert_eq!(ok_release.status(), StatusCode::SEE_OTHER);
    let redirect_to = location(&ok_release).to_string();
    assert_eq!(redirect_to, "/tracker/my-agents?released=ASH-1");

    let unclaim_calls: Vec<_> = f
        .tracker_calls()
        .into_iter()
        .filter(|c| c.path == "/tracker/items/ASH-1/unclaim")
        .collect();
    assert_eq!(unclaim_calls.len(), 1);
    assert_eq!(unclaim_calls[0].body, json!({ "token": "" }));

    let after_release = body(f.get(&redirect_to).await).await;
    assert!(after_release.contains("Released claim on"), "{after_release}");
    assert!(after_release.contains("ASH-1"), "{after_release}");
    assert!(
        !after_release.contains(&format!(r#"href="{}""#, escaped("/t/ASH/i/ASH-1"))),
        "released claim gone: {after_release}"
    );

    let err_release = f
        .post(
            "/tracker/my-agents/release",
            &f.signed("key=ASH-1&back=/tracker/my-agents"),
        )
        .await;
    assert_eq!(err_release.status(), StatusCode::BAD_REQUEST);
    let err_page = body(err_release).await;
    assert!(err_page.contains("item is not claimed"), "{err_page}");
}
