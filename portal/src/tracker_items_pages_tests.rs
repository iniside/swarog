//! End-to-end tests for `/t/{key}`, `/t/{key}/items`, `/t/{key}/items/new`,
//! the repository Issues/Docs tabs on `/r/{id}` and `/r/{id}/issues`.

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
use crate::browse_pages::{open_with_project, TrackerOpening, COUNT_BUDGET};
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, USER_ID};
use crate::gateway::tracker_types::DEFAULT_PAGE_LIMIT;
use crate::lore::fake_lore::FakeLore;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO_ID: &str = "0123456789abcdef0123456789abcdef";

struct Fixture {
    app: Router,
    portal: Arc<Portal>,
    cookie: String,
    session: Arc<Session>,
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
        portal,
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

fn encoded(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn pager_href(page: &str, label: &str) -> String {
    let pager = page
        .split(r#"<div class="pager">"#)
        .nth(1)
        .unwrap_or_else(|| panic!("expected pager: {page}"));
    let marker = format!(r#">{label}</a>"#);
    let before = pager
        .split(&marker)
        .next()
        .unwrap_or_else(|| panic!("expected {label} link in pager: {pager}"));
    before
        .rsplit(r#"href=""#)
        .next()
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .replace("&amp;", "&")
        .replace("&#x2f;", "/")
}

#[tokio::test]
async fn signed_in_and_anonymous_project_items_filter_chips_and_pagination() {
    let f = fixture(false, false).await;
    let area_id = {
        let mut state = f.gateway.state.lock().unwrap();
        let proj = state.tracker.add_project("ASH", "Ashfall", true);
        let pid = proj["id"].as_str().unwrap().to_string();
        state.tracker.projects[0]["description"] = json!("Studio game tracker");
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        let area = state.tracker.add_area(&pid, "Lighting");
        let area_id = area["id"].as_str().unwrap().to_string();
        let total = usize::try_from(DEFAULT_PAGE_LIMIT).unwrap() + 2;
        for i in 0..total {
            let item = state.tracker.add_item(
                "ASH",
                &format!("Item {i}"),
                if i % 2 == 0 { "bug" } else { "task" },
                if i == total - 1 { "in-progress" } else { "open" },
            );
            let key = item["key"].as_str().unwrap().to_string();
            let stored = state.tracker.items.iter_mut().find(|it| it["key"] == key).unwrap();
            stored["priority"] = json!(if i == total - 1 { "p1" } else { "p2" });
            stored["flags"] = json!(if i == total - 1 { vec!["regression"] } else { vec![] });
            stored["area"] = json!(area_id);
            if i == total - 2 {
                stored["priority"] = json!("");
                stored["area"] = json!("");
                stored["owner"] = json!("");
            }
            stored["claimed_for"] = json!(if i == total - 1 { HANDLE } else { "" });
        }
        area_id
    };

    // Anonymous access works even with public_client: None and hides write/admin chrome + repo link.
    let anon_res = f.get_anon("/t/ASH").await;
    assert_eq!(anon_res.status(), StatusCode::OK);
    let anon_page = body(anon_res).await;
    assert!(
        anon_page.contains("ASH") && anon_page.contains("Ashfall"),
        "{anon_page}"
    );
    assert!(anon_page.contains("Studio game tracker"), "{anon_page}");
    assert!(anon_page.contains("You are not signed in"), "{anon_page}");
    assert!(
        !anon_page.contains(&escaped("/t/ASH/items/new")),
        "anonymous hides New item: {anon_page}"
    );
    assert!(
        !anon_page.contains(&escaped("/t/ASH/settings")),
        "anonymous hides Settings tab: {anon_page}"
    );
    assert!(
        !anon_page.contains(&escaped(&format!("/r/{REPO_ID}"))),
        "publicProject hides repo link: {anon_page}"
    );
    assert!(
        anon_page.contains(&format!(r#"href="{}""#, escaped("/t/ASH/docs"))),
        "{anon_page}"
    );
    assert!(
        anon_page.contains(&format!(
            r#"<a class="key" href="{}">ASH-52</a>"#,
            escaped("/t/ASH/i/ASH-52")
        )),
        "{anon_page}"
    );
    assert!(anon_page.contains(r#"<span class="cur">Items</span>"#), "{anon_page}");
    assert!(
        anon_page.contains("<td>Lighting</td>"),
        "area UUID must resolve to Lighting: {anon_page}"
    );
    // Decision 4: empty owner and delegate cells are the mockup's dimmed dash, not a bare one.
    assert!(
        anon_page.contains(r#"<td class="mono"><span class="dim">—</span></td>"#),
        "empty owner/delegate must be a dimmed dash: {anon_page}"
    );
    // The row with an empty priority, flags and area shows three dimmed cells in a row; its empty owner
    // is the mono cell right after the state badge.
    let flat: String = anon_page.lines().map(str::trim).collect();
    let dash = r#"<td><span class="dim">—</span></td>"#;
    assert!(
        flat.contains(&dash.repeat(3)),
        "empty priority, flags and area: {anon_page}"
    );
    assert!(
        flat.contains(
            r#"open</span></td><td><span class="dim">—</span></td><td class="mono"><span class="dim">—</span></td>"#
        ),
        "no milestone, then empty owner: {anon_page}"
    );
    assert!(
        !anon_page.contains("<td>—</td>") && !anon_page.contains(r#"<td class="mono">—</td>"#),
        "{anon_page}"
    );
    for chip in ["state", "type", "priority", "flag", "area", "owner", "claimed_for"] {
        assert!(
            anon_page.contains(&format!(">{chip}</button>")),
            "missing {chip} chip: {anon_page}"
        );
    }
    let anon_calls = f.tracker_calls();
    assert!(
        anon_calls
            .iter()
            .all(|c| c.path.starts_with("/tracker/public/") && c.bearer.is_none()),
        "{anon_calls:?}"
    );

    // Anonymous /t/{key}/items also works and filters + paginates cleanly.
    let filtered = body(
        f.get_anon(&format!("/t/ASH/items?q={}", encoded("state:in-progress")))
            .await,
    )
    .await;
    assert!(filtered.contains("ASH-52"), "{filtered}");
    assert!(!filtered.contains("ASH-51"), "{filtered}");
    assert!(filtered.contains("state: <b>in-progress</b>"), "{filtered}");

    // Pagination on /t/ASH (Next -> page 2 -> Previous -> page 1).
    let next_href = pager_href(&anon_page, "Next");
    assert!(next_href.starts_with("/t/ASH?cursor="), "{next_href}");
    let page2 = body(f.get_anon(&next_href).await).await;
    assert!(page2.contains("ASH-1") && page2.contains("ASH-2"), "{page2}");
    let prev_href = pager_href(&page2, "Previous");
    let back_page1 = body(f.get_anon(&prev_href).await).await;
    assert!(back_page1.contains("ASH-52"), "{back_page1}");

    // Signed-in view shows admin badge, Settings tab and New item button; a `/t/{key}` page reads no repository, so it
    // carries no repository id (decision 5).
    let signed_page = body(f.get("/t/ASH").await).await;
    assert!(signed_page.contains(&escaped("/t/ASH/items/new")), "{signed_page}");
    assert!(signed_page.contains(&escaped("/t/ASH/settings")), "{signed_page}");
    assert!(
        !signed_page.contains(REPO_ID) && !signed_page.contains("Linked repository"),
        "{signed_page}"
    );

    // Active area chip resolves area UUID to area name.
    let area_filtered = body(
        f.get(&format!("/t/ASH?q={}", encoded(&format!("area:{area_id}"))))
            .await,
    )
    .await;
    assert!(area_filtered.contains("area: <b>Lighting</b>"), "{area_filtered}");

    // Non-admin / read-only member hides New item and Settings tab.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["actions"] = json!(["read"]);
    }
    let ro_page = body(f.get("/t/ASH").await).await;
    assert!(
        !ro_page.contains(&escaped("/t/ASH/items/new")),
        "read-only hides New item: {ro_page}"
    );
    assert!(
        !ro_page.contains(&escaped("/t/ASH/settings")),
        "read-only hides Settings: {ro_page}"
    );

    // Invalid query error from tracker renders 400 with inline banner and keeps q.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::BAD_REQUEST, "state: one of open, in-progress".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/items/list"));
    }
    let bad_q = f.get("/t/ASH?q=state%3Afinished").await;
    assert_eq!(bad_q.status(), StatusCode::BAD_REQUEST);
    let bad_page = body(bad_q).await;
    assert!(bad_page.contains("state: one of open, in-progress"), "{bad_page}");
    assert!(bad_page.contains(r#"value="state:finished""#), "{bad_page}");
}

#[tokio::test]
async fn private_and_unknown_projects_render_identical_404_for_anonymous_callers() {
    let f = fixture(true, false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("SECRET", "Secret Internal Project", false);
    }

    let priv_res = f.get_anon("/t/SECRET").await;
    let miss_res = f.get_anon("/t/UNKNOWN").await;
    assert_eq!(priv_res.status(), StatusCode::NOT_FOUND);
    assert_eq!(miss_res.status(), StatusCode::NOT_FOUND);
    let priv_body = body(priv_res).await;
    let miss_body = body(miss_res).await;
    assert_eq!(
        priv_body, miss_body,
        "private and unknown project 404 pages must be identical"
    );
    assert!(
        !priv_body.contains("SECRET") && !priv_body.contains("Secret Internal"),
        "{priv_body}"
    );

    let priv_items_res = f.get_anon("/t/SECRET/items").await;
    let miss_items_res = f.get_anon("/t/UNKNOWN/items").await;
    assert_eq!(priv_items_res.status(), StatusCode::NOT_FOUND);
    assert_eq!(miss_items_res.status(), StatusCode::NOT_FOUND);
    assert_eq!(body(priv_items_res).await, body(miss_items_res).await);
}

#[tokio::test]
async fn new_item_csrf_duplicates_override_and_refusal_banners() {
    let f = fixture(true, false).await;
    let area_id = {
        let mut state = f.gateway.state.lock().unwrap();
        let proj = state.tracker.add_project("ASH", "Ashfall", false);
        let pid = proj["id"].as_str().unwrap().to_string();
        let area = state.tracker.add_area(&pid, "Lighting");
        state
            .tracker
            .add_item("ASH", "Night fog pops at the ridge", "bug", "open");
        area["id"].as_str().unwrap().to_string()
    };

    // Anonymous GET and POST redirect to login.
    let anon_get = f.get_anon("/t/ASH/items/new").await;
    assert_eq!(anon_get.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon_get), "/login?next=%2Ft%2FASH%2Fitems%2Fnew");
    let anon_post = f.post_anon("/t/ASH/items/new", "title=Hello&item_type=bug").await;
    assert_eq!(anon_post.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&anon_post), "/login?next=%2Ft%2FASH%2Fitems%2Fnew");

    // Signed-in GET renders form with CSRF, live vocabulary, and area UUID options.
    let get_res = f.get("/t/ASH/items/new").await;
    assert_eq!(get_res.status(), StatusCode::OK);
    let get_page = body(get_res).await;
    assert!(
        get_page.contains(&format!(r#"name="csrf" value="{}""#, f.session.csrf)),
        "{get_page}"
    );
    assert!(
        get_page.contains(&format!(r#"value="{area_id}">Lighting</option>"#)),
        "{get_page}"
    );
    assert!(
        !get_page.contains("distinct_because"),
        "distinct_because only appears on DuplicatesFound: {get_page}"
    );

    // Missing CSRF is refused 403 before createItem is called.
    let no_csrf = f.post("/t/ASH/items/new", "title=Night+fog&item_type=bug").await;
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);
    assert!(
        f.tracker_calls()
            .iter()
            .all(|c| c.path != "/tracker/projects/ASH/items"),
        "CSRF refusal must precede createItem"
    );

    // 400 refusal preserves all inputs and shows server message in Banner.
    let invalid_res = f
        .post(
            "/t/ASH/items/new",
            &f.signed(&format!(
                "title=&body=Body+kept&item_type=task&priority=p1&flags=urgent&area={area_id}&owner={}&delegate={}&on_behalf_of={}&model=gpt-5",
                encoded(HANDLE),
                encoded(HANDLE),
                encoded(HANDLE),
            )),
        )
        .await;
    assert_eq!(invalid_res.status(), StatusCode::BAD_REQUEST);
    let invalid_page = body(invalid_res).await;
    assert!(invalid_page.contains("title must not be empty"), "{invalid_page}");
    assert!(invalid_page.contains(">Body kept</textarea>"), "{invalid_page}");
    assert!(invalid_page.contains(r#"value="task" selected"#), "{invalid_page}");
    assert!(invalid_page.contains(r#"value="p1" selected"#), "{invalid_page}");
    assert!(invalid_page.contains(r#"value="urgent""#), "{invalid_page}");
    assert!(
        invalid_page.contains(&format!(r#"value="{area_id}" selected"#)),
        "{invalid_page}"
    );
    assert!(invalid_page.contains(r#"value="gpt-5""#), "{invalid_page}");

    // 409 conflict refusal surfaces server message in Banner with preserved inputs.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = Some((StatusCode::CONFLICT, "duplicate check conflicted".to_string()));
    }
    let conflict_res = f
        .post(
            "/t/ASH/items/new",
            &f.signed("title=Keep+title&body=Keep+body&item_type=bug"),
        )
        .await;
    assert_eq!(conflict_res.status(), StatusCode::CONFLICT);
    let conflict_page = body(conflict_res).await;
    assert!(conflict_page.contains("duplicate check conflicted"), "{conflict_page}");
    assert!(
        conflict_page.contains(r#"value="Keep title""#) && conflict_page.contains(">Keep body</textarea>"),
        "{conflict_page}"
    );

    // Clear fault, trigger DuplicatesFound -> renders candidates + preserved inputs + distinct_because.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = None;
    }
    let dup_res = f
        .post(
            "/t/ASH/items/new",
            &f.signed(&format!(
                "title=Night+fog&body=Detailed+notes&item_type=bug&priority=p1&flags=urgent,+regression&area={area_id}&model=opus",
            )),
        )
        .await;
    assert_eq!(dup_res.status(), StatusCode::OK);
    let dup_page = body(dup_res).await;
    assert!(dup_page.contains("Possible duplicates"), "{dup_page}");
    assert!(
        dup_page.contains(&format!(
            r#"<a class="key" href="{}">ASH-1</a>"#,
            escaped("/t/ASH/i/ASH-1")
        )),
        "{dup_page}"
    );
    assert!(dup_page.contains("Night fog pops at the ridge"), "{dup_page}");
    assert!(dup_page.contains(r#"name="distinct_because""#), "{dup_page}");
    assert!(dup_page.contains(r#"value="Night fog""#), "{dup_page}");
    assert!(dup_page.contains(">Detailed notes</textarea>"), "{dup_page}");
    assert!(dup_page.contains(r#"value="p1" selected"#), "{dup_page}");
    assert!(dup_page.contains(r#"value="urgent, regression""#), "{dup_page}");
    assert!(
        dup_page.contains(&format!(r#"value="{area_id}" selected"#)),
        "{dup_page}"
    );
    assert!(dup_page.contains(r#"value="opus""#), "{dup_page}");

    // Resubmitting with distinct_because creates the item and redirects 303 to /t/ASH/i/ASH-2.
    let ok_res = f
        .post(
            "/t/ASH/items/new",
            &f.signed(&format!(
                "title=Night+fog&body=Detailed+notes&item_type=bug&priority=p1&flags=urgent,+regression&area={area_id}&model=opus&distinct_because=Different+cascade+path",
            )),
        )
        .await;
    assert_eq!(ok_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&ok_res), "/t/ASH/i/ASH-2");

    let create_calls: Vec<_> = f
        .tracker_calls()
        .into_iter()
        .filter(|c| c.path == "/tracker/projects/ASH/items")
        .collect();
    let last_body = &create_calls.last().unwrap().body;
    assert_eq!(last_body["flags"], json!(["urgent", "regression"]));
    assert_eq!(last_body["area"], json!(area_id));
    assert_eq!(last_body["distinct_because"], json!("Different cascade path"));
}

#[tokio::test]
async fn repository_page_shows_issues_and_docs_tabs_when_linked_and_degrades_on_503() {
    let f = fixture(true, true).await;
    let repo_url = format!("/r/{REPO_ID}");

    // Unlinked repository: 200 OK, no Issues/Docs tabs, and NO stale partial banner.
    let unlinked_signed = f.get(&repo_url).await;
    assert_eq!(unlinked_signed.status(), StatusCode::OK);
    let unlinked_html = body(unlinked_signed).await;
    assert!(
        !unlinked_html.contains(">Issues</a>") && !unlinked_html.contains(">Docs</a>"),
        "{unlinked_html}"
    );
    assert!(
        !unlinked_html.contains("Some of this page could not be read"),
        "404 must not mark partial: {unlinked_html}"
    );

    // Link a private project to the repository: signed-in user sees tabs, anonymous does not.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
    }
    let linked_signed = body(f.get(&repo_url).await).await;
    let issues = escaped(&format!("{repo_url}/issues"));
    let docs = escaped(&format!("{repo_url}/docs"));
    assert!(
        linked_signed.contains(&format!(r#"<a class="tab" href="{issues}">Issues</a>"#)),
        "{linked_signed}"
    );
    assert!(
        linked_signed.contains(&format!(r#"<a class="tab" href="{docs}">Docs</a>"#)),
        "{linked_signed}"
    );

    let linked_anon_private = body(f.get_anon(&repo_url).await).await;
    assert!(
        !linked_anon_private.contains(">Issues</a>") && !linked_anon_private.contains(">Docs</a>"),
        "{linked_anon_private}"
    );
    assert!(
        !linked_anon_private.contains("Some of this page could not be read"),
        "{linked_anon_private}"
    );

    // Make the project public: anonymous caller now sees Issues and Docs tabs too.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["public"] = json!(true);
    }
    let linked_anon_public = body(f.get_anon(&repo_url).await).await;
    assert!(
        linked_anon_public.contains(&format!(r#"<a class="tab" href="{issues}">Issues</a>"#)),
        "{linked_anon_public}"
    );
    assert!(
        linked_anon_public.contains(&format!(r#"<a class="tab" href="{docs}">Docs</a>"#)),
        "{linked_anon_public}"
    );
    assert!(
        f.tracker_calls()
            .iter()
            .any(|c| c.path == "/tracker/public/projects/by-repository" && c.bearer.is_none()),
        "anonymous repo page must call publicProjectByRepository without bearer"
    );

    // Tracker 503 on by-repository hides Issues/Docs tabs gracefully and never fails /r/{id}.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "tracker down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/by-repository"));
    }
    let down_signed = f.get(&repo_url).await;
    assert_eq!(down_signed.status(), StatusCode::OK);
    let down_signed_html = body(down_signed).await;
    assert!(
        !down_signed_html.contains(">Issues</a>") && !down_signed_html.contains(">Docs</a>"),
        "{down_signed_html}"
    );

    let down_anon = f.get_anon(&repo_url).await;
    assert_eq!(down_anon.status(), StatusCode::OK);
    let down_anon_html = body(down_anon).await;
    assert!(
        !down_anon_html.contains(">Issues</a>") && !down_anon_html.contains(">Docs</a>"),
        "{down_anon_html}"
    );

    // Tracker timeout past COUNT_BUDGET also hides tabs gracefully without blocking past budget.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = None;
        state.tracker.status_when = None;
        state.tracker.delay = Some(COUNT_BUDGET * 4);
        state.tracker.delay_when = Some(|path, _| path.ends_with("/by-repository"));
    }
    let started = Instant::now();
    let late_anon = f.get_anon(&repo_url).await;
    assert_eq!(late_anon.status(), StatusCode::OK);
    assert!(
        started.elapsed() < COUNT_BUDGET * 3,
        "repo lookup must respect COUNT_BUDGET"
    );
}

#[tokio::test]
async fn repository_tracker_open_requires_the_project_and_answers_tracker_errors() {
    let f = fixture(true, true).await;
    let session = Some(&*f.session);

    let Err(unlinked) = open_with_project(&f.portal, session, REPO_ID).await else {
        panic!("a repository with no project opened")
    };
    assert!(matches!(
        unlinked,
        TrackerOpening::Tracker(crate::gateway::OpError::NotFound)
    ));
    let unlinked = unlinked.answer(&f.portal, session).await;
    assert_eq!(unlinked.status(), StatusCode::NOT_FOUND);
    let unlinked = body(unlinked).await;
    assert!(
        unlinked.contains("This project does not exist, or you may not read it."),
        "{unlinked}"
    );

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
    }
    let Ok((opened, project)) = open_with_project(&f.portal, session, REPO_ID).await else {
        panic!("the linked project did not open")
    };
    assert_eq!(project.key, "ASH");
    assert_eq!(opened.project.map(|p| p.key).as_deref(), Some("ASH"));

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "tracker down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/by-repository"));
    }
    let Err(down) = open_with_project(&f.portal, session, REPO_ID).await else {
        panic!("a tracker 503 opened the page")
    };
    assert!(matches!(
        down,
        TrackerOpening::Tracker(crate::gateway::OpError::Unavailable(_))
    ));
    assert_eq!(
        down.answer(&f.portal, session).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );

    let Err(missing) = open_with_project(&f.portal, session, "fedcba9876543210fedcba9876543210").await else {
        panic!("an unknown repository opened")
    };
    assert!(matches!(missing, TrackerOpening::Repository(_)));
    assert_eq!(missing.answer(&f.portal, session).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn repository_issues_lists_the_projects_items_under_the_repository() {
    let f = fixture(true, true).await;
    let repo_url = format!("/r/{REPO_ID}");
    let issues_url = format!("{repo_url}/issues");

    let unlinked = f.get(&issues_url).await;
    assert_eq!(unlinked.status(), StatusCode::NOT_FOUND);
    assert!(body(unlinked)
        .await
        .contains("This project does not exist, or you may not read it."));

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state
            .tracker
            .add_item("ASH", "Night fog pops at the ridge", "bug", "open");
    }
    let signed = f.get(&issues_url).await;
    assert_eq!(signed.status(), StatusCode::OK);
    let signed = body(signed).await;
    let issues = escaped(&issues_url);
    assert!(
        signed.contains(&format!(r#"<a class="tab on" href="{issues}">Issues</a>"#)),
        "{signed}"
    );
    assert!(
        signed.contains(&format!(
            r#"<a class="tab" href="{}">Docs</a>"#,
            escaped(&format!("{repo_url}/docs"))
        )),
        "{signed}"
    );
    assert!(signed.contains(r#"<span class="cur">Issues</span>"#), "{signed}");
    assert!(signed.contains("ashfall-game"), "{signed}");
    assert!(
        signed.contains(&format!(
            r#"<a class="key" href="{}">ASH-1</a>"#,
            escaped(&format!("{issues_url}/1"))
        )),
        "{signed}"
    );
    assert!(signed.contains(&format!(r#"action="{issues}""#)), "{signed}");
    assert!(signed.contains(&escaped(&format!("{issues_url}/new"))), "{signed}");
    assert!(
        signed.contains(&escaped(&format!("{repo_url}/settings/tracker"))),
        "{signed}"
    );
    assert!(
        !signed.contains(&escaped("/t/ASH")),
        "no /t links under the repository: {signed}"
    );

    let anon = f.get_anon(&issues_url).await;
    assert_eq!(anon.status(), StatusCode::OK);
    let anon = body(anon).await;
    assert!(anon.contains("You are not signed in"), "{anon}");
    assert!(
        anon.contains(&format!(
            r#"<a class="key" href="{}">ASH-1</a>"#,
            escaped(&format!("{issues_url}/1"))
        )),
        "{anon}"
    );
    assert!(
        !anon.contains(&escaped(&format!("{issues_url}/new"))),
        "anonymous hides New item: {anon}"
    );

    let filtered = body(f.get_anon(&format!("{issues_url}?q={}", encoded("state:done"))).await).await;
    assert!(
        filtered.contains(&format!(r#"href="{issues}?q=" aria-label="Clear state filter""#)),
        "{filtered}"
    );
    assert!(!filtered.contains("ASH-1</a>"), "{filtered}");

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["public"] = json!(false);
    }
    assert_eq!(f.get_anon(&issues_url).await.status(), StatusCode::NOT_FOUND);

    let tracker_page = body(f.get("/t/ASH").await).await;
    assert!(
        tracker_page.contains(&format!(
            r#"<a class="key" href="{}">ASH-1</a>"#,
            escaped("/t/ASH/i/ASH-1")
        )),
        "{tracker_page}"
    );
    assert!(
        tracker_page.contains(r#"<span class="cur">Items</span>"#),
        "{tracker_page}"
    );
}

#[tokio::test]
async fn item_detail_new_item_and_item_actions_under_the_repository_stay_under_their_base() {
    let f = fixture(true, true).await;
    let issues_url = format!("/r/{REPO_ID}/issues");
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state
            .tracker
            .add_item("ASH", "Night fog pops at the ridge", "bug", "open");
        state.tracker.add_item("ASH", "Ridge shader stalls", "task", "open");
        state.tracker.add_project("CORE", "Core", true);
        state.tracker.add_item("CORE", "Shared fog sampler", "task", "open");
        state
            .tracker
            .add_document("ASH", "fog-plan", "plan", "draft", "Fog plan", "Plan body");
        for (to_kind, to) in [("item", "ASH-2"), ("item", "CORE-1"), ("document", "fog-plan")] {
            state.tracker.links.push(json!({
                "from": "ASH-1", "kind": "mentions", "to_kind": to_kind, "to": to,
                "source": "manual", "source_ref": "", "created_by": HANDLE, "on_behalf_of": "", "model": "", "created_at": "2026-12-10T10:00:00Z"
            }));
        }
    }

    // The detail under the repository: repository chrome, forms and own links under /r, another project's item under /t.
    let item_url = format!("{issues_url}/1");
    let detail = f.get(&item_url).await;
    assert_eq!(detail.status(), StatusCode::OK);
    let detail = body(detail).await;
    assert!(
        detail.contains("ashfall-game") && detail.contains("Night fog pops at the ridge"),
        "{detail}"
    );
    assert!(
        detail.contains(&format!(r#"<a href="{}">Issues</a>"#, escaped(&issues_url))),
        "{detail}"
    );
    assert!(
        detail.contains(&format!(r#"action="{}/state""#, escaped(&item_url))),
        "{detail}"
    );
    assert!(
        detail.contains(&format!(r#"href="{}">ASH-2</a>"#, escaped(&format!("{issues_url}/2")))),
        "{detail}"
    );
    assert!(
        detail.contains(&format!(r#"href="{}">CORE-1</a>"#, escaped("/t/CORE/i/CORE-1"))),
        "{detail}"
    );
    assert!(
        detail.contains(&format!(
            r#"href="{}">fog-plan</a>"#,
            escaped(&format!("/r/{REPO_ID}/docs/fog-plan"))
        )),
        "{detail}"
    );
    assert!(
        !detail.contains(&escaped("/t/ASH")),
        "no /t/ASH links under the repository: {detail}"
    );

    // `{n}` that names no item number, or an unknown item, is the tracker's Not found.
    assert_eq!(f.get(&format!("{issues_url}/01")).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(f.get(&format!("{issues_url}/x")).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(f.get(&format!("{issues_url}/9")).await.status(), StatusCode::NOT_FOUND);

    // A state change under the repository redirects under the repository; a refusal re-renders there.
    let refused = f
        .post(
            &format!("{item_url}/state"),
            &f.signed("expected_version=1&state=needs-decision&subject="),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused = body(refused).await;
    assert!(
        refused.contains("ashfall-game") && refused.contains(&format!(r#"action="{}/state""#, escaped(&item_url))),
        "{refused}"
    );
    let moved = f
        .post(
            &format!("{item_url}/state"),
            &f.signed("expected_version=1&state=in-progress"),
        )
        .await;
    assert_eq!(moved.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&moved), item_url);
    let commented = f.post(&format!("{item_url}/comment"), &f.signed("body=Seen+it")).await;
    assert_eq!(commented.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&commented), item_url);
    assert_eq!(
        f.gateway.state.lock().unwrap().tracker.items[0]["state"],
        json!("in-progress")
    );

    // The same under /t stays under /t, and its links to another project's item stay /t/{other}.
    let t_detail = body(f.get("/t/ASH/i/ASH-1").await).await;
    assert!(
        t_detail.contains(&format!(r#"href="{}">ASH-2</a>"#, escaped("/t/ASH/i/ASH-2"))),
        "{t_detail}"
    );
    assert!(
        t_detail.contains(&format!(r#"href="{}">CORE-1</a>"#, escaped("/t/CORE/i/CORE-1"))),
        "{t_detail}"
    );
    assert!(
        t_detail.contains(&format!(r#"href="{}">fog-plan</a>"#, escaped("/t/ASH/docs/fog-plan"))),
        "{t_detail}"
    );
    let t_moved = f
        .post("/t/ASH/i/ASH-1/state", &f.signed("expected_version=2&state=open"))
        .await;
    assert_eq!(t_moved.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&t_moved), "/t/ASH/i/ASH-1");

    // An anonymous visitor is sent to sign in for a new item under the repository.
    let new_url = format!("{issues_url}/new");
    let anon_new = f.get_anon(&new_url).await;
    assert_eq!(anon_new.status(), StatusCode::SEE_OTHER);

    // New item under the repository: the form posts there and the created item opens there.
    let new_page = f.get(&new_url).await;
    assert_eq!(new_page.status(), StatusCode::OK);
    let new_page = body(new_page).await;
    assert!(new_page.contains("ashfall-game"), "{new_page}");
    assert!(
        new_page.contains(&format!(r#"action="{}""#, escaped(&new_url))),
        "{new_page}"
    );
    let created = f
        .post(&new_url, &f.signed("title=Lantern+flicker+at+dusk&item_type=bug"))
        .await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&created), format!("{issues_url}/3"));
    let t_created = f
        .post(
            "/t/ASH/items/new",
            &f.signed("title=Bridge+collision+gap&item_type=bug"),
        )
        .await;
    assert_eq!(t_created.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&t_created), "/t/ASH/i/ASH-4");
}

#[tokio::test]
async fn item_pages_under_the_repository_answer_anonymous_reads_and_refuse_what_they_cannot_place() {
    let f = fixture(true, true).await;
    let issues_url = format!("/r/{REPO_ID}/issues");

    // A POST under a repository with no project is the tracker's Not found, before any tracker write.
    let unlinked = f
        .post(
            &format!("{issues_url}/1/state"),
            &f.signed("expected_version=1&state=done"),
        )
        .await;
    assert_eq!(unlinked.status(), StatusCode::NOT_FOUND);
    assert!(body(unlinked)
        .await
        .contains("This project does not exist, or you may not read it."));

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state
            .tracker
            .add_item("ASH", "Night fog pops at the ridge", "bug", "open");
    }

    // Anonymous: a public repository's public project renders the item under the repository.
    let anon = f.get_anon(&format!("{issues_url}/1")).await;
    assert_eq!(anon.status(), StatusCode::OK);
    let anon = body(anon).await;
    assert!(
        anon.contains("ashfall-game") && anon.contains("Night fog pops at the ridge"),
        "{anon}"
    );
    assert!(anon.contains("You are not signed in"), "{anon}");

    // A POST with `{n}` that names no item number is Not found and writes nothing.
    let writes_before = f.tracker_calls().len();
    for n in ["01", "x", "1-2"] {
        let bad = f
            .post(
                &format!("{issues_url}/{n}/state"),
                &f.signed("expected_version=1&state=done"),
            )
            .await;
        assert_eq!(bad.status(), StatusCode::NOT_FOUND, "{n}");
    }
    assert!(
        f.tracker_calls()[writes_before..]
            .iter()
            .all(|c| !c.path.ends_with("/state")),
        "{:?}",
        f.tracker_calls()
    );
    assert_eq!(f.gateway.state.lock().unwrap().tracker.items[0]["state"], json!("open"));

    // A private project is Not found to an anonymous visitor, like a missing one.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["public"] = json!(false);
    }
    assert_eq!(
        f.get_anon(&format!("{issues_url}/1")).await.status(),
        StatusCode::NOT_FOUND
    );
}

/// ASH, public: ASH-1 open, ASH-2 obsolete, ASH-3 duplicate, and ASH-4 the step task of the plan `fog-plan`.
fn seed_filters(f: &Fixture) {
    let mut state = f.gateway.state.lock().unwrap();
    let tracker = &mut state.tracker;
    tracker.add_project("ASH", "Ashfall", true);
    for (title, state) in [
        ("Open", "open"),
        ("Old", "obsolete"),
        ("Twin", "duplicate"),
        ("Step", "open"),
    ] {
        tracker.add_item("ASH", title, "task", state);
    }
    tracker.add_document("ASH", "fog-plan", "plan", "draft", "Fog plan", "Body");
    tracker.add_document("ASH", "notes", "reference", "draft", "Notes", "Body");
    tracker.add_doc_step(
        "ASH",
        "fog-plan",
        json!({ "id": "1", "key": "ASH-4", "title": "1: Step", "state": "open" }),
    );
}

fn lists(page: &str, key: &str) -> bool {
    page.contains(&format!(">{key}</a>"))
}

/// The `q` of the link `marker` belongs to: the nearest `href` before it, or the one opening the same tag.
fn q_of(page: &str, before: &str) -> String {
    let at = page.find(before).unwrap_or_else(|| panic!("no {before}: {page}"));
    let href = page[..at]
        .rsplit(r#"href=""#)
        .next()
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let href = href.replace("&amp;", "&").replace("&#x2f;", "/");
    let url = url::Url::parse(&format!("http://portal{href}")).unwrap();
    let q = url.query_pairs().find(|(name, _)| name == "q");
    q.unwrap_or_else(|| panic!("no q in {href}")).1.into_owned()
}

fn query_sent(f: &Fixture) -> String {
    let calls = f.tracker_calls();
    let call = calls.iter().rev().find(|c| c.path.ends_with("/items/list")).unwrap();
    call.body["query"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn no_q_lists_with_the_default_filter_and_an_empty_q_lists_everything() {
    let f = fixture(false, false).await;
    seed_filters(&f);
    for anonymous in [false, true] {
        let read = |path: &'static str| {
            let f = &f;
            async move {
                body(if anonymous {
                    f.get_anon(path).await
                } else {
                    f.get(path).await
                })
                .await
            }
        };
        let page = read("/t/ASH").await;
        assert_eq!(query_sent(&f), "-state:obsolete -state:duplicate");
        assert!(
            page.contains(r#"name="q" value="-state:obsolete -state:duplicate""#),
            "{page}"
        );
        assert!(
            lists(&page, "ASH-1") && !lists(&page, "ASH-2") && !lists(&page, "ASH-3"),
            "{page}"
        );

        let all = read("/t/ASH?q=").await;
        assert_eq!(query_sent(&f), "");
        assert!(lists(&all, "ASH-2") && lists(&all, "ASH-3"), "{all}");
    }

    // Each negated chip clears its own token, and clearing the last one lists everything.
    let page = body(f.get("/t/ASH").await).await;
    assert!(page.contains("not state: <b>obsolete</b>"), "{page}");
    let clear = |value: &str| format!(r#"" aria-label="Clear not state filter">not state: <b>{value}</b>"#);
    assert_eq!(q_of(&page, &clear("obsolete")), "-state:duplicate");
    assert_eq!(q_of(&page, &clear("duplicate")), "-state:obsolete");
    let one = body(f.get("/t/ASH?q=-state%3Aduplicate").await).await;
    assert_eq!(q_of(&one, &clear("duplicate")), "");
    // The positive chip of an excluded field is still offered.
    assert!(page.contains(">state</button>"), "{page}");
}

#[tokio::test]
async fn pager_of_an_empty_q_keeps_it_and_still_lists_everything() {
    let f = fixture(false, false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        for i in 0..=DEFAULT_PAGE_LIMIT {
            let kind = if i == 0 { "obsolete" } else { "open" };
            state.tracker.add_item("ASH", "Item", "task", kind);
        }
    }
    let first = body(f.get_anon("/t/ASH?q=").await).await;
    let next = pager_href(&first, "Next");
    assert!(next.starts_with("/t/ASH?q=&cursor="), "{next}");
    let second = body(f.get_anon(&next).await).await;
    assert_eq!(query_sent(&f), "");
    assert!(lists(&second, "ASH-1"), "{second}");
    assert!(pager_href(&second, "Previous").starts_with("/t/ASH?q="), "{second}");
}

#[tokio::test]
async fn plan_chip_offers_plans_and_filters_by_them() {
    let f = fixture(false, false).await;
    seed_filters(&f);
    for anonymous in [false, true] {
        let page = body(if anonymous {
            f.get_anon("/t/ASH?q=").await
        } else {
            f.get("/t/ASH?q=").await
        })
        .await;
        assert_eq!(q_of(&page, r#"">fog-plan</a>"#), "plan:fog-plan");
        assert_eq!(q_of(&page, r#"">Any plan "#), "has:plan");
        assert_eq!(q_of(&page, r#"">No plan "#), "no:plan");
        assert!(!page.contains(">notes</a>"), "a reference document is no plan: {page}");
    }
    let calls = f.tracker_calls();
    assert!(
        calls
            .iter()
            .any(|c| c.path.starts_with("/tracker/public/") && c.path.ends_with("/documents/list")),
        "{calls:?}"
    );

    let filtered = body(f.get("/t/ASH?q=plan%3Afog-plan").await).await;
    assert!(lists(&filtered, "ASH-4") && !lists(&filtered, "ASH-1"), "{filtered}");
    assert!(filtered.contains("plan: <b>fog-plan</b>"), "{filtered}");
    let without = body(f.get("/t/ASH?q=no%3Aplan").await).await;
    assert!(!lists(&without, "ASH-4") && lists(&without, "ASH-1"), "{without}");
    assert!(without.contains("plan: <b>none</b>"), "{without}");

    let unknown = f.get("/t/ASH?q=plan%3Anotes").await;
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn sort_menu_replaces_the_sort_token() {
    let f = fixture(false, false).await;
    seed_filters(&f);
    let page = body(f.get_anon("/t/ASH?q=type%3Atask%20sort%3Apriority").await).await;
    assert!(page.contains("Sort: Priority"), "{page}");
    assert_eq!(q_of(&page, r#"">Newest</a>"#), "type:task");
    assert_eq!(q_of(&page, r#"">Recently updated</a>"#), "type:task sort:updated");

    let unsorted = body(f.get("/t/ASH").await).await;
    assert!(unsorted.contains("Sort: Newest"), "{unsorted}");
    assert_eq!(
        q_of(&unsorted, r#"">Priority</a>"#),
        "-state:obsolete -state:duplicate sort:priority"
    );
}

#[tokio::test]
async fn milestone_chip_offers_any_milestone() {
    let f = fixture(false, false).await;
    seed_filters(&f);
    f.gateway.state.lock().unwrap().tracker.add_milestone("ASH", "Alpha");
    let page = body(f.get_anon("/t/ASH?q=").await).await;
    assert_eq!(q_of(&page, r#"">Any milestone "#), "has:milestone");
    let any = body(f.get_anon("/t/ASH?q=has%3Amilestone").await).await;
    assert!(any.contains("milestone: <b>any</b>"), "{any}");
}

#[tokio::test]
async fn filter_links_quote_a_value_holding_a_space() {
    let f = fixture(false, false).await;
    let handle = "Lukasz Baran#2260";
    {
        let mut state = f.gateway.state.lock().unwrap();
        state
            .tracker
            .users
            .push(("user-lukasz".to_string(), handle.to_string()));
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_item("ASH", "His", "task", "open");
        state.tracker.add_item("ASH", "Theirs", "task", "open");
        state.tracker.items[0]["owner"] = json!(handle);
        state.tracker.items[0]["claimed_for"] = json!(handle);
    }
    let page = body(f.get("/t/ASH?q=").await).await;
    for field in ["owner", "claimed_for"] {
        let token = format!(r#"{field}:"{handle}""#);
        // The menu option of the handle is the only link labelled with it.
        let before = format!(r#"">{handle}</a>"#);
        let marked = page.split(r#"<div class="menu" role="menu">"#).collect::<Vec<_>>();
        let menu = marked
            .iter()
            .find(|menu| menu.contains(&before) && menu.contains(&format!("?q={field}")))
            .unwrap_or_else(|| panic!("no {field} option: {page}"));
        assert_eq!(q_of(menu, &before), token);

        let response = f.get(&format!("/t/ASH?q={}", encoded(&token))).await;
        assert_eq!(response.status(), StatusCode::OK);
        let filtered = body(response).await;
        assert!(lists(&filtered, "ASH-1") && !lists(&filtered, "ASH-2"), "{filtered}");
        assert!(filtered.contains(&format!("{field}: <b>Lukasz Baran")), "{filtered}");

        let negated = body(f.get(&format!("/t/ASH?q=-{}", encoded(&token))).await).await;
        assert!(!lists(&negated, "ASH-1") && lists(&negated, "ASH-2"), "{negated}");
        assert!(negated.contains(&format!("not {field}: <b>Lukasz Baran")), "{negated}");
    }
}

#[tokio::test]
async fn has_delegate_chip_writes_its_token_and_clears_only_it() {
    let f = fixture(false, false).await;
    seed_filters(&f);
    f.gateway.state.lock().unwrap().tracker.items[0]["delegate"] = json!(HANDLE);
    let page = body(f.get_anon("/t/ASH?q=").await).await;
    assert_eq!(q_of(&page, r#"">Has delegate</a>"#), "has:delegate");
    let applied = body(f.get_anon("/t/ASH?q=type%3Atask%20has%3Adelegate").await).await;
    assert!(lists(&applied, "ASH-1") && !lists(&applied, "ASH-4"), "{applied}");
    assert!(!applied.contains(">Has delegate</a>"), "{applied}");
    assert_eq!(q_of(&applied, r#"" aria-label="Clear delegate filter""#), "type:task");
}

#[tokio::test]
async fn sort_menu_reads_a_quoted_sort_value() {
    let f = fixture(false, false).await;
    seed_filters(&f);
    let page = body(f.get_anon("/t/ASH?q=sort%3A%22updated%22").await).await;
    assert!(page.contains("Sort: Recently updated"), "{page}");
    assert!(page.contains(r#"aria-checked="true""#), "{page}");
}

#[tokio::test]
async fn empty_list_wording_is_true_for_an_empty_project_and_a_filtered_one() {
    let f = fixture(false, false).await;
    f.gateway
        .state
        .lock()
        .unwrap()
        .tracker
        .add_project("ASH", "Ashfall", true);
    let plain = body(f.get_anon("/t/ASH").await).await;
    assert!(plain.contains("No items to show"), "{plain}");
    assert!(!plain.contains("No matching items"), "{plain}");
    let all = body(f.get_anon("/t/ASH?q=").await).await;
    assert!(all.contains("This project has no items yet."), "{all}");
    let filtered = body(f.get_anon("/t/ASH?q=type%3Abug").await).await;
    assert!(filtered.contains("No matching items"), "{filtered}");
}

#[tokio::test]
async fn a_failed_plan_read_leaves_the_list_and_the_built_in_plan_options() {
    let f = fixture(false, false).await;
    seed_filters(&f);
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.tracker.status_when = Some(|path, _| path.ends_with("/documents/list"));
    }
    let response = f.get("/t/ASH?q=").await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(lists(&page, "ASH-4"), "{page}");
    assert_eq!(q_of(&page, r#"">Any plan "#), "has:plan");
    assert!(!page.contains(">fog-plan</a>"), "{page}");
}

#[path = "tracker_views_pages_tests.rs"]
mod views;
