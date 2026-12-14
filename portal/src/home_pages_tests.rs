//! Home end to end over the fake issuer, the fake loreserver and the fake gateway: its crumb, heading and repository
//! count, the Review requested, Your open merge requests and Your locks panels with the reads they send, a stale lock,
//! a locks page lorehub holds more of, a panel whose read fails beside the panels that render, and the sidebar's Home item.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::{Branch, Repository};
use serde_json::{json, Value};
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, REPO_DENIED, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::merge_request_pages::tests::{branch_hex, branch_id};
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const BOB: &str = "user-bob";

struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    cookie: String,
    gateway: FakeGateway,
}

/// A lock on `path` in `REPO` held by `owner`, `stale` or not.
fn lock(path: &str, owner: &str, stale: bool) -> Value {
    json!({
        "repository": REPO, "repository_name": "game", "branch": "main", "path": path, "owner_id": owner,
        "owner_handle": HANDLE, "locked_at": "2026-01-01T00:00:00Z", "stale": stale,
    })
}

/// The portal signed in as `USER_ID` over repository `REPO` (`game`), whose gateway holds "Asked of me" by Bob with
/// the user as reviewer, "Mine open" by the user, "Other open" by Bob, and the locks `locks`.
async fn fixture(locks: Vec<Value>) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        let id: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&REPO[i * 2..i * 2 + 2], 16).unwrap()).collect();
        state.repositories =
            vec![Repository { id: Bytes::from(id), name: "game".to_string(), default_branch_name: "main".to_string(), ..Default::default() }];
        state.branches = ["main", "feature/ask", "feature/mine", "feature/other"]
            .into_iter()
            .map(|name| Branch { id: branch_id(name), name: name.to_string(), latest: Bytes::from_static(&[1; 32]), ..Default::default() })
            .collect();
    }
    let gateway = FakeGateway::over(&fake);
    {
        let mut state = gateway.state.lock().unwrap();
        state.locks = locks;
        let reviews = &mut state.reviews;
        reviews.caller_id = USER_ID.to_string();
        reviews.users = vec![(USER_ID.to_string(), HANDLE.to_string()), (BOB.to_string(), "Bob#5678".to_string())];
        let asked = reviews.add(REPO, &branch_hex("feature/ask"), &branch_hex("main"), "Asked of me", BOB, "open");
        let reviewer = json!({ "user_id": USER_ID, "handle": HANDLE, "state": "requested" });
        reviews.reviewers.insert(asked["id"].as_str().unwrap().to_string(), vec![reviewer]);
        reviews.add(REPO, &branch_hex("feature/mine"), &branch_hex("main"), "Mine open", USER_ID, "open");
        reviews.add(REPO, &branch_hex("feature/other"), &branch_hex("main"), "Other open", BOB, "open");
    }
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
    portal.sessions.insert(cookie.clone(), Session::new(USER_ID.to_string(), HANDLE.to_string(), login), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture { _issuer: issuer, app, cookie, gateway }
}

impl Fixture {
    async fn home(&self) -> (StatusCode, String) {
        let request = Request::get("/").header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        let response = self.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap().replace("&#x2f;", "/"))
    }

    /// The calls to `path` that read a panel's rows (limit 10), not the shell's counts.
    fn panel_calls(&self, path: &str) -> Vec<Call> {
        self.gateway.calls().into_iter().filter(|c| c.path.ends_with(path) && c.body["limit"] == 10).collect()
    }
}

/// The part of `page` from the panel titled `title` to the next panel.
fn panel<'p>(page: &'p str, title: &str) -> &'p str {
    let from = page.split_once(&format!(r#"<div class="panel-title">{title}</div>"#)).map_or("", |(_, rest)| rest);
    from.split_once("</section>").map_or(from, |(panel, _)| panel)
}

#[tokio::test]
async fn home_shows_the_reviews_asked_of_the_user_their_open_merge_requests_and_their_locks() {
    let f = fixture(vec![lock("Maps/Fresh.umap", USER_ID, false), lock("Maps/Old.umap", USER_ID, true), lock("Other.umap", BOB, false)]).await;
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"<nav class="crumbs" aria-label="Breadcrumbs"><span class="cur">Home</span></nav>"#), "{page}");
    assert!(page.contains("<h1>Home</h1>"), "{page}");
    assert!(page.contains("Reviews, merge requests and locks across your 1 repository</div>"), "{page}");
    assert!(page.contains(r#"<a class="nav-item active" href="/">"#), "{page}");

    let review = panel(&page, "Review requested from you");
    assert!(review.contains(r#"<div class="panel-meta">1 open</div>"#), "{review}");
    assert!(review.contains(r#"href="/merge-requests?tab=open&amp;who=review">View all</a>"#), "{review}");
    assert!(review.contains("Asked of me</a>") && review.contains("feature/ask → main") && review.contains("Bob#5678"), "{review}");
    assert!(!review.contains("Mine open") && !review.contains("Other open"), "{review}");

    let mine = panel(&page, "Your open merge requests");
    assert!(mine.contains(r#"<div class="panel-meta">1 open</div>"#), "{mine}");
    assert!(mine.contains("Mine open</a>") && mine.contains(r#"<span class="mono">game</span>"#), "{mine}");
    assert!(!mine.contains("Asked of me") && !mine.contains("Other open"), "{mine}");

    let locks = panel(&page, "Your locks");
    assert!(locks.contains(r#"<div class="panel-meta">2 held</div>"#), "{locks}");
    assert!(locks.contains(r#"<a class="btn sm ghost" href="/locks">Manage</a>"#), "{locks}");
    assert!(locks.contains("Maps/Fresh.umap</div><div class=\"dim small\">game · held "), "{locks}");
    assert!(locks.contains(r#"Maps/Old.umap</div><div class="row small" style="gap: 6px"><span class="badge warn">Stale</span><span class="dim">game · held "#), "{locks}");
    assert!(!locks.contains("Other.umap"), "{locks}");

    let asked = f.panel_calls("/review/merge-requests/list");
    let filters: Vec<(Value, Value, Value)> =
        asked.iter().map(|c| (c.body["state"].clone(), c.body["reviewer_id"].clone(), c.body["author_id"].clone())).collect();
    assert!(filters.contains(&(json!("open"), json!(USER_ID), json!(""))), "{filters:?}");
    assert!(filters.contains(&(json!("open"), json!(""), json!(USER_ID))), "{filters:?}");
    assert_eq!(filters.len(), 2, "{filters:?}");
    assert_eq!(f.panel_calls("/lorehub/my-locks/list").len(), 1);
}

#[tokio::test]
async fn a_locks_page_lore_holds_more_of_counts_its_rows_with_a_plus() {
    let held = (0..11).map(|i| lock(&format!("File{i}.umap"), USER_ID, false)).collect();
    let f = fixture(held).await;
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let locks = panel(&page, "Your locks");
    assert!(locks.contains(r#"<div class="panel-meta">10+ held</div>"#), "{locks}");
    assert!(locks.contains("File9.umap") && !locks.contains("File10.umap"), "{locks}");
}

#[tokio::test]
async fn a_failed_review_read_leaves_only_its_panel_unknown() {
    let f = fixture(vec![lock("Maps/Fresh.umap", USER_ID, false)]).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        // The panel's read alone: the shell counts the same filter one row at a time.
        state.review_status_when = Some(|body| body["reviewer_id"] != "" && body["limit"] != 1);
    }
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let review = panel(&page, "Review requested from you");
    assert!(review.contains("Merge requests unknown") && !review.contains("panel-meta"), "{review}");
    assert!(panel(&page, "Your open merge requests").contains("Mine open</a>"), "{page}");
    assert!(panel(&page, "Your locks").contains("Maps/Fresh.umap"), "{page}");
    assert!(page.contains(crate::browse_pages::tests::STALE), "an unknown panel is partial: {page}");
}

#[tokio::test]
async fn failed_mine_and_locks_reads_leave_their_panels_unknown() {
    let f = fixture(Vec::new()).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.review_status_when = Some(|body| body["author_id"] != "");
        state.locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    }
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(panel(&page, "Review requested from you").contains("Asked of me</a>"), "{page}");
    let mine = panel(&page, "Your open merge requests");
    assert!(mine.contains("Merge requests unknown") && !mine.contains("panel-meta"), "{mine}");
    let locks = panel(&page, "Your locks");
    assert!(locks.contains("Locks unknown") && !locks.contains("panel-meta"), "{locks}");
}

#[tokio::test]
async fn empty_panels_say_so() {
    let f = fixture(Vec::new()).await;
    f.gateway.state.lock().unwrap().reviews.merge_requests.clear();
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(panel(&page, "Review requested from you").contains("No reviews requested"), "{page}");
    assert!(panel(&page, "Your open merge requests").contains("No open merge requests"), "{page}");
    assert!(panel(&page, "Your locks").contains("No locks"), "{page}");
    assert!(panel(&page, "Your locks").contains(r#"<div class="panel-meta">0 held</div>"#), "{page}");
    assert!(!page.contains(crate::browse_pages::tests::STALE), "empty panels are an answer: {page}");
}

#[tokio::test]
async fn a_repository_with_no_name_read_shows_the_placeholder_never_its_id() {
    let mut nameless = lock("Maps/Fresh.umap", USER_ID, false);
    nameless["repository_name"] = json!("");
    let f = fixture(vec![nameless]).await;
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("locks across your repositories</div>"), "no repository count without the names: {page}");
    let mine = panel(&page, "Your open merge requests");
    assert!(mine.contains(r#"<span class="mono">unknown repository</span>"#), "{mine}");
    let locks = panel(&page, "Your locks");
    assert!(locks.contains("Maps/Fresh.umap</div><div class=\"dim small\">unknown repository · held "), "{locks}");
    for shown in [mine, locks, panel(&page, "Review requested from you")] {
        assert!(!shown.contains(&format!(">{REPO}<")) && !shown.contains(&format!("{REPO} ·")), "{shown}");
    }
}

#[tokio::test]
async fn a_failed_locks_read_alone_leaves_its_panel_unknown_and_the_page_partial() {
    let f = fixture(vec![lock("Maps/Fresh.umap", USER_ID, false)]).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.locks_status_spares_shell = true;
    }
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(panel(&page, "Your locks").contains("Locks unknown"), "{page}");
    assert!(page.contains(crate::browse_pages::tests::STALE), "unknown locks are partial: {page}");
}

#[tokio::test]
async fn a_slow_locks_read_that_answers_shows_its_locks_and_leaves_the_page_whole() {
    let f = fixture(vec![lock("Maps/Fresh.umap", USER_ID, false)]).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.my_locks_delay = Some(crate::browse_pages::COUNT_BUDGET * 2);
        state.my_locks_delay_spares_shell = true;
    }
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let locks = panel(&page, "Your locks");
    assert!(locks.contains("Maps/Fresh.umap") && !locks.contains("Locks unknown"), "{locks}");
    assert!(!page.contains(crate::browse_pages::tests::STALE), "a slow read that answers is no miss: {page}");
}

#[tokio::test]
async fn repository_names_that_cannot_be_read_mark_the_home_partial() {
    let f = fixture(Vec::new()).await;
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(crate::browse_pages::tests::STALE), "unread names are partial: {page}");
}

#[tokio::test]
async fn a_repository_past_the_first_page_of_names_is_named_by_its_own_read_and_the_home_is_whole() {
    let f = fixture(Vec::new()).await;
    {
        let other = "fedcba9876543210fedcba9876543210";
        let id: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&other[i * 2..i * 2 + 2], 16).unwrap()).collect();
        let tools = Repository { id: Bytes::from(id), name: "tools".to_string(), ..Default::default() };
        f.gateway.lore.state.lock().unwrap().repositories.insert(0, tools);
    }
    f.gateway.state.lock().unwrap().page = 1;
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Asked of me") && page.contains("game"), "{page}");
    assert!(!page.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{page}");
    assert!(!page.contains(crate::browse_pages::tests::STALE), "a name read by id is no miss: {page}");
}

/// Adds "Gone open" by the user on `REPO_DENIED`, a repository loreserver no longer holds: neither the user's exchanged
/// token nor the anonymous one opens it.
fn gone_merge_request(f: &Fixture) {
    let mut state = f.gateway.state.lock().unwrap();
    state.reviews.add(REPO_DENIED, &branch_hex("feature/mine"), &branch_hex("main"), "Gone open", USER_ID, "open");
}

#[tokio::test]
async fn a_merge_request_of_a_repository_not_found_leaves_the_home_whole() {
    let f = fixture(Vec::new()).await;
    gone_merge_request(&f);
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let mine = panel(&page, "Your open merge requests");
    assert!(mine.contains("Gone open</a>") && mine.contains("Mine open</a>"), "{mine}");
    assert!(!page.contains(crate::browse_pages::tests::STALE), "a repository not found is an answer: {page}");
}

#[tokio::test]
async fn a_failed_branch_listing_beside_a_repository_not_found_still_marks_the_home_partial() {
    let f = fixture(Vec::new()).await;
    gone_merge_request(&f);
    f.gateway.lore.state.lock().unwrap().refuse_method = Some(("BranchList", tonic::Code::Unavailable));
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(crate::browse_pages::tests::STALE), "a failed listing is partial: {page}");
}
