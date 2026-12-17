//! End-to-end tests for `GET /t/{key}/docs`, `GET /t/{key}/docs/{slug}`, and `POST /t/{key}/docs/{slug}/decision`,
//! `POST /t/{key}/docs/{slug}/status`, and the same under the project's repository (`/r/{id}/docs/...`).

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
const REV_SIG_1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const REV_SIG_2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

pub(crate) struct Fixture {
    app: Router,
    cookie: String,
    session: Arc<Session>,
    pub(crate) gateway: FakeGateway,
    _issuer: FakeIssuer,
}

pub(crate) async fn fixture(with_public_client: bool) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake_lore = FakeLore::default();
    {
        // Repository `REPO_ID` (`ashfall-game`), public, which a test links to a project for the `/r/{id}/docs` pages.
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

    pub(crate) async fn get(&self, path: &str) -> Response {
        let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::empty()).unwrap()).await
    }

    pub(crate) async fn get_anon(&self, path: &str) -> Response {
        self.send(Request::get(path).body(Body::empty()).unwrap()).await
    }

    pub(crate) async fn post(&self, path: &str, form: &str) -> Response {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::from(form.to_string())).unwrap()).await
    }

    pub(crate) async fn post_anon(&self, path: &str, form: &str) -> Response {
        let request = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.send(request.body(Body::from(form.to_string())).unwrap()).await
    }

    pub(crate) fn signed(&self, form: &str) -> String {
        format!("csrf={}&{form}", self.session.csrf)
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

fn location(response: &Response) -> &str {
    response.headers().get(header::LOCATION).unwrap().to_str().unwrap()
}

fn escaped(href: &str) -> String {
    href.replace('/', "&#x2f;")
}

fn link_href(page: &str, label: &str) -> String {
    let marker = format!(r#">{label}</a>"#);
    let before = page
        .split(&marker)
        .next()
        .unwrap_or_else(|| panic!("expected link {label}: {page}"));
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
async fn signed_in_and_anonymous_docs_list_and_detail_with_404_parity() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_document(
            "ASH",
            "night-lighting-plan",
            "plan",
            "in progress",
            "Frostreach night lighting",
            "## Overview\n\nBody text",
        );
        state.tracker.add_doc_step(
            "ASH",
            "night-lighting-plan",
            json!({ "id": "1", "key": "ASH-1", "title": "Fix fog", "state": "done", "claimed_for": null }),
        );
        state.tracker.add_doc_step(
            "ASH",
            "night-lighting-plan",
            json!({ "id": "2", "key": "ASH-2", "title": "Bake light", "state": "open", "claimed_for": "Bob#5678" }),
        );

        state.tracker.add_project("SECRET", "Secret", false);
        state
            .tracker
            .add_document("SECRET", "secret-plan", "plan", "draft", "Hidden plan", "Secret body");
    }

    // Anonymous list & detail work even when public_client is None.
    let anon_list_res = f.get_anon("/t/ASH/docs").await;
    assert_eq!(anon_list_res.status(), StatusCode::OK);
    let anon_list = body(anon_list_res).await;
    assert!(anon_list.contains("Frostreach night lighting"), "{anon_list}");
    assert!(anon_list.contains("night-lighting-plan"), "{anon_list}");
    assert!(anon_list.contains("1/2"), "{anon_list}");
    assert!(
        anon_list.contains(&escaped("/t/ASH/docs/night-lighting-plan")),
        "{anon_list}"
    );

    let anon_doc_res = f.get_anon("/t/ASH/docs/night-lighting-plan").await;
    assert_eq!(anon_doc_res.status(), StatusCode::OK);
    let anon_doc = body(anon_doc_res).await;
    assert!(anon_doc.contains("Frostreach night lighting"), "{anon_doc}");
    assert!(anon_doc.contains("1/2"), "{anon_doc}");
    assert!(
        !anon_doc.contains(r#"id="decide""#),
        "anonymous view must not render decision form: {anon_doc}"
    );

    let anon_calls = f.tracker_calls();
    assert!(
        anon_calls
            .iter()
            .all(|c| c.path.starts_with("/tracker/public/") && c.bearer.is_none()),
        "{anon_calls:?}"
    );
    assert!(
        anon_calls.iter().all(|c| !c.path.ends_with("/revisions")),
        "initial doc detail must not fetch revisions on load: {anon_calls:?}"
    );

    // Signed-in list & detail render decision form and call user ops.
    let signed_list = body(f.get("/t/ASH/docs").await).await;
    assert!(signed_list.contains("Frostreach night lighting"), "{signed_list}");
    let signed_doc = body(f.get("/t/ASH/docs/night-lighting-plan").await).await;
    assert!(signed_doc.contains(r#"id="decide""#), "{signed_doc}");
    assert!(signed_doc.contains("Record decision"), "{signed_doc}");

    // Read-only member hides decision form.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["actions"] = json!(["read"]);
    }
    let ro_doc = body(f.get("/t/ASH/docs/night-lighting-plan").await).await;
    assert!(!ro_doc.contains(r#"id="decide""#), "{ro_doc}");

    // Private vs missing 404 parity on both /docs and /docs/{slug}.
    let priv_list = f.get_anon("/t/SECRET/docs").await;
    let miss_list = f.get_anon("/t/MISSING/docs").await;
    assert_eq!(priv_list.status(), StatusCode::NOT_FOUND);
    assert_eq!(miss_list.status(), StatusCode::NOT_FOUND);
    let priv_list_body = body(priv_list).await;
    let miss_list_body = body(miss_list).await;
    assert_eq!(priv_list_body, miss_list_body);
    assert!(
        !priv_list_body.contains("SECRET") && !priv_list_body.contains("Hidden plan"),
        "{priv_list_body}"
    );

    let priv_doc = f.get_anon("/t/SECRET/docs/secret-plan").await;
    let miss_doc_proj = f.get_anon("/t/MISSING/docs/secret-plan").await;
    let miss_doc_slug = f.get_anon("/t/ASH/docs/does-not-exist").await;
    assert_eq!(priv_doc.status(), StatusCode::NOT_FOUND);
    assert_eq!(miss_doc_proj.status(), StatusCode::NOT_FOUND);
    assert_eq!(miss_doc_slug.status(), StatusCode::NOT_FOUND);
    let d1 = body(priv_doc).await;
    let d2 = body(miss_doc_proj).await;
    let d3 = body(miss_doc_slug).await;
    assert_eq!(d1, d2);
    assert_eq!(d2, d3);
    assert!(!d1.contains("SECRET") && !d1.contains("secret-plan"), "{d1}");
}

#[tokio::test]
async fn docs_list_filters_by_type_and_query_and_paginates_with_cursor_trail() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        for i in 1..=55 {
            let slug = format!("doc-{i:02}");
            let doc_type = if i <= 3 { "research" } else { "plan" };
            let title = if i == 2 {
                "Wwise bank research".to_string()
            } else {
                format!("Document {i:02}")
            };
            state
                .tracker
                .add_document("ASH", &slug, doc_type, "draft", &title, "Shared body");
        }
    }

    // Type filter chips rendered from vocabulary.doc_types; filtering by ?type=research + ?q=wwise works.
    let page1_res = f.get_anon("/t/ASH/docs").await;
    assert_eq!(page1_res.status(), StatusCode::OK);
    let page1 = body(page1_res).await;
    assert!(page1.contains("doc-01") && page1.contains("doc-50"), "{page1}");
    assert!(!page1.contains("doc-51"), "{page1}");
    assert!(
        page1.contains("?type=plan") && page1.contains("?type=research"),
        "{page1}"
    );

    let research_page = body(f.get_anon("/t/ASH/docs?type=research").await).await;
    assert!(
        research_page.contains("doc-01") && research_page.contains("Wwise bank research"),
        "{research_page}"
    );
    assert!(!research_page.contains("doc-04"), "{research_page}");

    let search_page = body(f.get_anon("/t/ASH/docs?type=research&q=wwise").await).await;
    assert!(search_page.contains("Wwise bank research"), "{search_page}");
    assert!(!search_page.contains("doc-01"), "{search_page}");

    // Bidirectional cursor_trail pagination on /t/ASH/docs.
    let next_href = link_href(&page1, "Next");
    assert!(next_href.contains("cursor=50"), "{next_href}");
    let page2 = body(f.get_anon(&next_href).await).await;
    assert!(page2.contains("doc-51") && page2.contains("doc-55"), "{page2}");
    assert!(!page2.contains("doc-01"), "{page2}");

    let prev_href = link_href(&page2, "Previous");
    let back = body(f.get_anon(&prev_href).await).await;
    assert!(back.contains("doc-01") && back.contains("doc-50"), "{back}");

    // Malformed cursor surfaces 400 Banner.
    let bad_cursor = f.get_anon("/t/ASH/docs?cursor=bad").await;
    assert_eq!(bad_cursor.status(), StatusCode::BAD_REQUEST);
    let bad_body = body(bad_cursor).await;
    assert!(bad_body.contains("cursor is malformed"), "{bad_body}");
}

#[tokio::test]
async fn doc_detail_renders_markdown_step_breakdown_and_addressed_items() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.add_project("CORE", "Core", true);
        state.tracker.add_project("PRIV", "Private", false);
        state.tracker.add_item("ASH", "Night fog pops", "bug", "in-progress");
        state.tracker.add_item("CORE", "Shared shader hook", "task", "open");
        state.tracker.add_item("PRIV", "Hidden issue", "task", "open");

        state.tracker.add_document(
            "ASH",
            "lighting-plan",
            "plan",
            "in progress",
            "Lighting plan",
            "## Plan\n\nFog <script>alert(1)</script> [bad](javascript:alert(1)) [guide](docs/guide.md)",
        );
        state.tracker.add_doc_step(
            "ASH",
            "lighting-plan",
            json!({ "id": "1", "key": "ASH-1", "title": "Step one", "state": "done", "claimed_for": null }),
        );
        state.tracker.add_doc_step(
            "ASH",
            "lighting-plan",
            json!({ "id": "2", "key": "ASH-2", "title": "Step two", "state": "done", "claimed_for": null }),
        );
        state.tracker.add_doc_step(
            "ASH",
            "lighting-plan",
            json!({ "id": "3", "key": "ASH-3", "title": "Step three", "state": "in-progress", "claimed_for": "Ann#1234" }),
        );
        state.tracker.add_doc_step(
            "ASH",
            "lighting-plan",
            json!({ "id": "4", "key": "ASH-4", "title": "Step four", "state": "blocked", "claimed_for": null }),
        );

        state.tracker.links.extend([
            json!({ "from": "lighting-plan", "kind": "addresses", "to_kind": "item", "to": "ASH-1", "source": "mention" }),
            json!({ "from": "lighting-plan", "kind": "addresses", "to_kind": "item", "to": "CORE-1", "source": "mention" }),
            json!({ "from": "lighting-plan", "kind": "addresses", "to_kind": "item", "to": "PRIV-1", "source": "mention" }),
        ]);
    }

    let page = body(f.get_anon("/t/ASH/docs/lighting-plan").await).await;

    // Safe markdown under CSP: HTML escaped, javascript: neutralized, relative link untouched.
    assert!(!page.contains("<script>alert(1)</script>"), "{page}");
    assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{page}");
    assert!(!page.contains("javascript:alert(1)"), "{page}");
    assert!(page.contains(r##"href="#""##), "{page}");
    assert!(page.contains(r#"href="docs/guide.md""#), "{page}");

    // Aggregated step counts (done/total + per-state breakdown) and task links.
    assert!(page.contains("2/4 done"), "{page}");
    assert!(page.contains("done: 2"), "{page}");
    assert!(page.contains("in-progress: 1"), "{page}");
    assert!(page.contains("blocked: 1"), "{page}");
    assert!(
        page.contains(&format!(r#"href="{}">ASH-1</a>"#, escaped("/t/ASH/i/ASH-1"))),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"href="{}">ASH-3</a>"#, escaped("/t/ASH/i/ASH-3"))),
        "{page}"
    );
    assert!(page.contains("Ann#1234"), "{page}");

    // Addressed items link to /t/{proj}/i/{item_key}; private addressed item is redacted.
    assert!(
        page.contains(&format!(r#"href="{}">ASH-1</a>"#, escaped("/t/ASH/i/ASH-1"))),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"href="{}">CORE-1</a>"#, escaped("/t/CORE/i/CORE-1"))),
        "{page}"
    );
    assert!(!page.contains("PRIV-1"), "{page}");
}

#[tokio::test]
async fn doc_detail_decisions_commits_and_revisions_paging_works() {
    let f = fixture(false).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.max_shown = 2;
        state.tracker.max_doc_commits = 2;
        let proj = state.tracker.add_project("ASH", "Ashfall", true);
        let pid = proj["id"].as_str().unwrap().to_string();
        state
            .tracker
            .add_document("ASH", "paged-plan", "plan", "in progress", "Paged plan", "Body");

        for i in 1..=55 {
            state.tracker.add_decision(
                &pid,
                json!({
                    "item": "",
                    "document": "paged-plan",
                    "recorded_by": HANDLE,
                    "on_behalf_of": "",
                    "model": "claude-opus-5",
                    "decided_by": HANDLE,
                    "what": format!("Doc decision {i:02}"),
                    "quote": "",
                }),
            );
            let sig = if i % 2 == 0 { REV_SIG_2 } else { REV_SIG_1 };
            state.tracker.add_commit(
                "ASH",
                json!({
                    "repository": REPO_ID,
                    "signature": sig,
                    "branch": "main",
                    "pushed_by": USER_ID,
                    "pushed_by_handle": format!("Pusher{i:02}#1000"),
                    "committed_by": "Author",
                    "created_by": "Author",
                    "committed_at": "2026-12-10T12:00:00Z",
                    "subject": format!("Commit subject {i:02}"),
                    "model": "claude-opus-5",
                    "agent_type": "implementer",
                    "session": "s1",
                    "kind": "code",
                    "task_key": "ASH-1",
                    "task_item": null,
                    "plan": "paged-plan",
                    "step": "1",
                    "trailers": [],
                    "metadata_read": true,
                    "seen_at": "2026-12-10T12:00:00Z",
                }),
            );
        }

        for v in 1..=6 {
            state.tracker.add_doc_revision(
                "ASH",
                "paged-plan",
                json!({
                    "version": v,
                    "title": format!("Rev title v{v}"),
                    "body": "Body",
                    "author": HANDLE,
                    "on_behalf_of": if v == 6 { "Elena#3307" } else { "" },
                    "model": "claude-opus-5",
                    "at": "2026-12-10T12:00:00Z",
                }),
            );
        }
    }

    // Initial load: shows newest 2 decisions, newest 2 commits (with /r/{repo}/rev/{sig} and pushed_by_handle), and Load revisions link.
    let page1 = body(f.get_anon("/t/ASH/docs/paged-plan").await).await;
    assert!(
        page1.contains("Doc decision 54") && page1.contains("Doc decision 55"),
        "{page1}"
    );
    assert!(!page1.contains("Doc decision 01"), "{page1}");
    assert!(
        page1.contains("Commit subject 55") && page1.contains("Commit subject 54"),
        "{page1}"
    );
    assert!(page1.contains("Pusher55#1000"), "{page1}");
    assert!(
        page1.contains(&format!(
            r#"href="{}""#,
            escaped(&format!("/r/{REPO_ID}/rev/{REV_SIG_1}"))
        )),
        "{page1}"
    );
    assert!(!page1.contains("Commit subject 01"), "{page1}");
    assert!(!page1.contains("Rev title v6"), "{page1}");

    // Decisions paging: Show all decisions -> Older decisions (decisions_cursor=50).
    let dec_all_href = link_href(&page1, "Show all decisions");
    assert!(dec_all_href.contains("decisions_all=1"), "{dec_all_href}");
    let dec_p1 = body(f.get_anon(&dec_all_href).await).await;
    assert!(
        dec_p1.contains("Doc decision 55") && dec_p1.contains("Doc decision 06"),
        "{dec_p1}"
    );
    assert!(!dec_p1.contains("Doc decision 05"), "{dec_p1}");
    let dec_older_href = link_href(&dec_p1, "Older decisions");
    assert!(dec_older_href.contains("decisions_cursor=50"), "{dec_older_href}");
    let dec_p2 = body(f.get_anon(&dec_older_href).await).await;
    assert!(
        dec_p2.contains("Doc decision 05") && dec_p2.contains("Doc decision 01"),
        "{dec_p2}"
    );

    // Commits paging: Show all commits -> Older commits (commits_cursor=50).
    let com_all_href = link_href(&page1, "Show all commits");
    assert!(com_all_href.contains("commits_all=1"), "{com_all_href}");
    let com_p1 = body(f.get_anon(&com_all_href).await).await;
    assert!(
        com_p1.contains("Commit subject 55") && com_p1.contains("Commit subject 06"),
        "{com_p1}"
    );
    assert!(!com_p1.contains("Commit subject 05"), "{com_p1}");
    let com_older_href = link_href(&com_p1, "Older commits");
    assert!(com_older_href.contains("commits_cursor=50"), "{com_older_href}");
    let com_p2 = body(f.get_anon(&com_older_href).await).await;
    assert!(
        com_p2.contains("Commit subject 05") && com_p2.contains("Commit subject 01"),
        "{com_p2}"
    );

    // Revision history paging (revisions=1 -> Older revisions with revisions_cursor=4).
    let rev_href = link_href(&page1, "Load revisions");
    assert!(rev_href.contains("revisions=1"), "{rev_href}");
    let rev_p1 = body(f.get_anon(&rev_href).await).await;
    assert!(
        rev_p1.contains("Rev title v6") && rev_p1.contains("Rev title v3"),
        "{rev_p1}"
    );
    assert!(rev_p1.contains("Elena#3307"), "{rev_p1}");
    assert!(!rev_p1.contains("Rev title v2"), "{rev_p1}");
    let rev_older_href = link_href(&rev_p1, "Older revisions");
    assert!(rev_older_href.contains("revisions_cursor=4"), "{rev_older_href}");
    let rev_p2 = body(f.get_anon(&rev_older_href).await).await;
    assert!(
        rev_p2.contains("Rev title v2") && rev_p2.contains("Rev title v1"),
        "{rev_p2}"
    );
    assert!(!rev_p2.contains("Rev title v6"), "{rev_p2}");

    let calls = f.tracker_calls();
    assert!(calls
        .iter()
        .any(|c| c.path == "/tracker/public/projects/ASH/decisions" && c.body["query"] == "doc:paged-plan"));
    assert!(calls
        .iter()
        .any(|c| c.path == "/tracker/public/commits" && c.body["plan"] == "paged-plan"));
    assert!(calls
        .iter()
        .any(|c| c.path == "/tracker/public/projects/ASH/documents/revisions" && c.body["slug"] == "paged-plan"));
}

#[tokio::test]
async fn doc_decision_post_enforces_auth_csrf_refusal_banners_and_redirects_303() {
    let f = fixture(true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", false);
        state
            .tracker
            .add_document("ASH", "fog-plan", "plan", "in progress", "Fog plan", "Body");
    }

    // Anonymous POST redirects to /login.
    let anon_post = f.post_anon("/t/ASH/docs/fog-plan/decision", "what=Ship+it").await;
    assert_eq!(anon_post.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&anon_post),
        "/login?next=%2Ft%2FASH%2Fdocs%2Ffog-plan%2Fdecision"
    );

    // Missing CSRF is refused 403 before calling gateway.
    let bad_csrf = f.post("/t/ASH/docs/fog-plan/decision", "what=Ship+it").await;
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);
    assert!(f
        .tracker_calls()
        .iter()
        .all(|c| c.path != "/tracker/projects/ASH/documents/decision"));

    // 400 refusal surfaces server text in Banner and preserves user inputs.
    let bad_400 = f
        .post(
            "/t/ASH/docs/fog-plan/decision",
            &f.signed("decided_by=Elena%233307&what=&quote=Keep+verbatim&on_behalf_of=Bob%235678&model=claude-opus-5"),
        )
        .await;
    assert_eq!(bad_400.status(), StatusCode::BAD_REQUEST);
    let page_400 = body(bad_400).await;
    assert!(page_400.contains("what must not be empty"), "{page_400}");
    assert!(page_400.contains(r#"value="Elena#3307""#), "{page_400}");
    assert!(page_400.contains(">Keep verbatim</textarea>"), "{page_400}");
    assert!(page_400.contains(r#"value="Bob#5678""#), "{page_400}");
    assert!(page_400.contains(r#"value="claude-opus-5""#), "{page_400}");

    // 409 conflict refusal surfaces server text in Banner and preserves inputs.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = Some((StatusCode::CONFLICT, "document changed concurrently".to_string()));
    }
    let conflict_res = f
        .post(
            "/t/ASH/docs/fog-plan/decision",
            &f.signed("what=Keep+decision&quote=Keep+quote"),
        )
        .await;
    assert_eq!(conflict_res.status(), StatusCode::CONFLICT);
    let conflict_page = body(conflict_res).await;
    assert!(
        conflict_page.contains("document changed concurrently"),
        "{conflict_page}"
    );
    assert!(conflict_page.contains(">Keep decision</textarea>"), "{conflict_page}");
    assert!(conflict_page.contains(">Keep quote</textarea>"), "{conflict_page}");

    // 403 refusal surfaces server text in Banner and preserves inputs.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = Some((StatusCode::FORBIDDEN, "write action required".to_string()));
    }
    let forbidden_res = f
        .post("/t/ASH/docs/fog-plan/decision", &f.signed("what=Forbidden+decision"))
        .await;
    assert_eq!(forbidden_res.status(), StatusCode::FORBIDDEN);
    let forbidden_page = body(forbidden_res).await;
    assert!(forbidden_page.contains("write action required"), "{forbidden_page}");
    assert!(
        forbidden_page.contains(">Forbidden decision</textarea>"),
        "{forbidden_page}"
    );

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.write_status = None;
    }

    // Happy-path 303 redirect to /t/ASH/docs/fog-plan and decision persisted.
    let ok_res = f
        .post(
            "/t/ASH/docs/fog-plan/decision",
            &f.signed("decided_by=Elena%233307&what=Keep+0.18+fog&quote=Looks+good&model=claude-opus-5"),
        )
        .await;
    assert_eq!(ok_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&ok_res), "/t/ASH/docs/fog-plan");

    let doc_after = body(f.get("/t/ASH/docs/fog-plan").await).await;
    assert!(doc_after.contains("Keep 0.18 fog"), "{doc_after}");
    assert!(doc_after.contains("Looks good"), "{doc_after}");
    assert!(doc_after.contains("Elena#3307"), "{doc_after}");
}

#[tokio::test]
async fn docs_under_the_repository_list_detail_and_decision_stay_under_the_repository() {
    let f = fixture(true).await;
    let docs_url = format!("/r/{REPO_ID}/docs");
    let doc_url = format!("{docs_url}/fog-plan");

    // A repository with no project has no Docs: the tracker's Not found, also for a decision.
    for url in [&docs_url, &doc_url] {
        let unlinked = f.get(url).await;
        assert_eq!(unlinked.status(), StatusCode::NOT_FOUND, "{url}");
        assert!(body(unlinked)
            .await
            .contains("This project does not exist, or you may not read it."));
    }
    let unlinked_post = f.post(&format!("{doc_url}/decision"), &f.signed("what=Ship+it")).await;
    assert_eq!(unlinked_post.status(), StatusCode::NOT_FOUND);

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state.tracker.add_project("CORE", "Core", true);
        state.tracker.add_item("ASH", "Night fog pops", "bug", "in-progress");
        state.tracker.add_item("CORE", "Shared shader hook", "task", "open");
        state
            .tracker
            .add_document("ASH", "fog-plan", "plan", "in progress", "Fog plan", "Body");
        state.tracker.add_doc_step(
            "ASH",
            "fog-plan",
            json!({ "id": "1", "key": "ASH-1", "title": "Step one", "state": "done", "claimed_for": null }),
        );
        state.tracker.links.extend([
            json!({ "from": "fog-plan", "kind": "addresses", "to_kind": "item", "to": "CORE-1", "source": "mention" }),
        ]);
    }

    // The list under the repository: repository chrome, the Docs tab on, rows linking under /r.
    let list = f.get(&docs_url).await;
    assert_eq!(list.status(), StatusCode::OK);
    let list = body(list).await;
    let docs = escaped(&docs_url);
    assert!(list.contains("ashfall-game") && list.contains("Fog plan"), "{list}");
    assert!(
        list.contains(&format!(r#"<a class="tab on" href="{docs}">Docs</a>"#)),
        "{list}"
    );
    assert!(list.contains(r#"<span class="cur">Docs</span>"#), "{list}");
    assert!(
        list.contains(&format!(r#"href="{}">Fog plan</a>"#, escaped(&doc_url))),
        "{list}"
    );
    assert!(list.contains(&format!(r#"action="{docs}""#)), "{list}");
    assert!(
        !list.contains(&escaped("/t/ASH")),
        "no /t/ASH links under the repository: {list}"
    );
    let anon_list = f.get_anon(&docs_url).await;
    assert_eq!(anon_list.status(), StatusCode::OK);
    let anon_list = body(anon_list).await;
    assert!(
        anon_list.contains("You are not signed in") && anon_list.contains(&escaped(&doc_url)),
        "{anon_list}"
    );

    // The detail under the repository: own items under /r, another project's item (`CORE-1`) stays /t/CORE.
    let detail = f.get(&doc_url).await;
    assert_eq!(detail.status(), StatusCode::OK);
    let detail = body(detail).await;
    assert!(
        detail.contains("ashfall-game") && detail.contains("Fog plan"),
        "{detail}"
    );
    assert!(detail.contains(&format!(r#"<a href="{docs}">Docs</a>"#)), "{detail}");
    assert!(
        detail.contains(&format!(
            r#"href="{}">ASH-1</a>"#,
            escaped(&format!("/r/{REPO_ID}/issues/1"))
        )),
        "{detail}"
    );
    assert!(
        detail.contains(&format!(r#"href="{}">CORE-1</a>"#, escaped("/t/CORE/i/CORE-1"))),
        "{detail}"
    );
    assert!(
        detail.contains(&format!(r#"action="{}/decision""#, escaped(&doc_url))),
        "{detail}"
    );
    assert!(
        !detail.contains(&escaped("/t/ASH")),
        "no /t/ASH links under the repository: {detail}"
    );
    assert_eq!(f.get_anon(&doc_url).await.status(), StatusCode::OK);
    assert_eq!(
        f.get(&format!("{docs_url}/does-not-exist")).await.status(),
        StatusCode::NOT_FOUND
    );

    // A refused decision re-renders under the repository; a recorded one redirects there.
    let refused = f
        .post(&format!("{doc_url}/decision"), &f.signed("what=&quote=Keep+verbatim"))
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused = body(refused).await;
    assert!(
        refused.contains("ashfall-game") && refused.contains(">Keep verbatim</textarea>"),
        "{refused}"
    );
    assert!(
        refused.contains(&format!(r#"action="{}/decision""#, escaped(&doc_url))),
        "{refused}"
    );
    let recorded = f
        .post(&format!("{doc_url}/decision"), &f.signed("what=Keep+0.18+fog"))
        .await;
    assert_eq!(recorded.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&recorded), doc_url);
    assert!(body(f.get(&doc_url).await).await.contains("Keep 0.18 fog"));
    let bad_slug = f
        .post(&format!("{docs_url}/..%2Fx/decision"), &f.signed("what=Nope"))
        .await;
    assert_eq!(bad_slug.status(), StatusCode::NOT_FOUND);

    // The same pages under /t keep /t links.
    let t_list = body(f.get("/t/ASH/docs").await).await;
    assert!(
        t_list.contains(&format!(r#"href="{}">Fog plan</a>"#, escaped("/t/ASH/docs/fog-plan"))),
        "{t_list}"
    );
    let t_detail = body(f.get("/t/ASH/docs/fog-plan").await).await;
    assert!(
        t_detail.contains(&format!(r#"href="{}">ASH-1</a>"#, escaped("/t/ASH/i/ASH-1"))),
        "{t_detail}"
    );
    let t_recorded = f.post("/t/ASH/docs/fog-plan/decision", &f.signed("what=Second")).await;
    assert_eq!(location(&t_recorded), "/t/ASH/docs/fog-plan");

    // A private project's Docs are Not found to an anonymous visitor under the repository.
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.projects[0]["public"] = json!(false);
    }
    assert_eq!(f.get_anon(&docs_url).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(f.get_anon(&doc_url).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn another_projects_document_under_the_repository_is_not_found_and_takes_no_decision() {
    let f = fixture(true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state.tracker.add_project("CORE", "Core", true);
        state
            .tracker
            .add_document("CORE", "core-plan", "plan", "in progress", "Core plan", "Body");
    }
    let doc_url = format!("/r/{REPO_ID}/docs/core-plan");
    assert_eq!(f.get(&doc_url).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(f.get_anon(&doc_url).await.status(), StatusCode::NOT_FOUND);
    let posted = f.post(&format!("{doc_url}/decision"), &f.signed("what=Ship+it")).await;
    assert_eq!(posted.status(), StatusCode::NOT_FOUND);
    assert!(f.gateway.state.lock().unwrap().tracker.decisions.is_empty());
    assert!(
        body(f.get("/t/CORE/docs/core-plan").await).await.contains("Core plan"),
        "the document itself is readable"
    );
}

#[tokio::test]
async fn an_anonymous_decision_under_the_repository_is_sent_to_sign_in() {
    let f = fixture(true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state
            .tracker
            .add_document("ASH", "fog-plan", "plan", "in progress", "Fog plan", "Body");
    }
    let post_url = format!("/r/{REPO_ID}/docs/fog-plan/decision");
    let anon = f.post_anon(&post_url, "what=Ship+it").await;
    assert_eq!(anon.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        location(&anon),
        format!("/login?next=%2Fr%2F{REPO_ID}%2Fdocs%2Ffog-plan%2Fdecision")
    );
    assert!(f
        .tracker_calls()
        .iter()
        .all(|c| !c.path.ends_with("/documents/decision")));
    assert!(f.gateway.state.lock().unwrap().tracker.decisions.is_empty());
}

#[tokio::test]
async fn a_writer_sees_the_status_control_and_a_post_sets_the_status_shown_in_provenance() {
    let f = fixture(true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["repository"] = json!(REPO_ID);
        state
            .tracker
            .add_document("ASH", "fog-plan", "plan", "in progress", "Fog plan", "Body");
    }
    let page = body(f.get("/t/ASH/docs/fog-plan").await).await;
    assert!(page.contains(r#"aria-label="Set status""#), "{page}");
    assert!(page.contains(r#"name="from_status" value="in progress""#), "{page}");
    assert!(page.contains("<option selected>in progress</option>"), "{page}");
    assert!(!page.contains("Status set by"), "no change yet: {page}");

    let anon = f
        .post_anon("/t/ASH/docs/fog-plan/status", "from_status=in+progress&status=done")
        .await;
    assert_eq!(anon.status(), StatusCode::SEE_OTHER);
    assert!(location(&anon).starts_with("/login"));
    let bad_csrf = f
        .post("/t/ASH/docs/fog-plan/status", "from_status=in+progress&status=done")
        .await;
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);
    assert!(f.tracker_calls().iter().all(|c| !c.path.ends_with("/documents/status")));

    let ok = f
        .post(
            "/t/ASH/docs/fog-plan/status",
            &f.signed("from_status=in+progress&status=waiting+for+approval"),
        )
        .await;
    assert_eq!(ok.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&ok), "/t/ASH/docs/fog-plan");
    let after = body(f.get("/t/ASH/docs/fog-plan").await).await;
    assert!(
        after.contains("<option selected>waiting for approval</option>"),
        "{after}"
    );
    assert!(after.contains("Status set by"), "{after}");
    assert!(after.contains(HANDLE), "{after}");

    // The same control under the project's repository.
    let under = f
        .post(
            &format!("/r/{REPO_ID}/docs/fog-plan/status"),
            &f.signed("from_status=waiting+for+approval&status=done"),
        )
        .await;
    assert_eq!(under.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&under), format!("/r/{REPO_ID}/docs/fog-plan"));
    assert_eq!(f.gateway.state.lock().unwrap().tracker.documents[0].1["status"], "done");
}

#[tokio::test]
async fn a_reader_sees_no_status_control_and_a_post_is_refused() {
    let f = fixture(true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state.tracker.projects[0]["actions"] = json!(["read"]);
        state
            .tracker
            .add_document("ASH", "fog-plan", "plan", "in progress", "Fog plan", "Body");
    }
    let page = body(f.get("/t/ASH/docs/fog-plan").await).await;
    assert!(page.contains("Fog plan"), "{page}");
    assert!(!page.contains("Set status"), "{page}");

    let refused = f
        .post(
            "/t/ASH/docs/fog-plan/status",
            &f.signed("from_status=in+progress&status=done"),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(body(refused).await.contains("write action required"));
    assert_eq!(
        f.gateway.state.lock().unwrap().tracker.documents[0].1["status"],
        "in progress"
    );
}

#[tokio::test]
async fn a_status_conflict_rerenders_with_the_current_status_named() {
    let f = fixture(true).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.tracker.add_project("ASH", "Ashfall", true);
        state
            .tracker
            .add_document("ASH", "fog-plan", "plan", "done", "Fog plan", "Body");
    }
    // The page the caller loaded showed "in progress"; the document has since become "done".
    let res = f
        .post(
            "/t/ASH/docs/fog-plan/status",
            &f.signed("from_status=in+progress&status=draft"),
        )
        .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let page = body(res).await;
    assert!(
        page.contains("the document&#x27;s status is &quot;done&quot;"),
        "{page}"
    );
    assert!(
        page.contains(r#"name="from_status" value="done""#),
        "the form now carries the current status: {page}"
    );
    assert!(
        page.contains("<option selected>draft</option>"),
        "the chosen status is kept: {page}"
    );
    assert_eq!(f.gateway.state.lock().unwrap().tracker.documents[0].1["status"], "done");
}

#[path = "tracker_doc_status_tests.rs"]
mod status_tests;
