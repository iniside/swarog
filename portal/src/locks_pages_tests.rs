//! The repository locks page end to end over the fake issuer, the fake loreserver and the fake gateway: each filter and
//! the `lore.locks` call it sends, the mine and stale filters applied to the page read only, the cursor and its links,
//! the locks-unknown state of a failed read, an unreadable repository, an owner without a handle and the stale badge.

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
use crate::fake_issuer::{FakeIssuer, HANDLE, PLAYER_ID, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, REPO_DENIED};
use crate::lore::fake_lore::FakeLore;
use crate::merge_request_pages::tests::branch_id;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO: &str = "0123456789abcdef0123456789abcdef";
/// A repository the one `lore.list` page does not hold.
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const BOB: &str = "player-bob";
/// An owner id no player account has: lore sends no handle for it.
const OPERATOR: &str = "operator-7";

struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    cookie: String,
    gateway: FakeGateway,
}

/// A lock on `path` of branch `branch` held by `owner` (id, handle), stale when `stale`.
fn lock(path: &str, branch: &str, owner: (&str, &str), stale: bool) -> Value {
    json!({
        "repository": REPO,
        "repository_name": "game",
        "branch": branch,
        "path": path,
        "owner_id": owner.0,
        "owner_handle": owner.1,
        "locked_at": "2026-12-01T10:00:00Z",
        "stale": stale,
    })
}

fn me() -> (&'static str, &'static str) {
    (PLAYER_ID, HANDLE)
}

fn bob() -> (&'static str, &'static str) {
    (BOB, "Bob#5678")
}

/// The portal signed in as `PLAYER_ID` over a fake loreserver holding repository `REPO`, named `game`, with branch
/// `main`, and a gateway whose `lore.locks` pages `locks`.
async fn fixture(locks: Vec<Value>) -> Fixture {
    serve(locks, false).await
}

/// The repository `hex`, named `game`, its default branch `main`.
fn repository(hex: &str) -> Repository {
    let id: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect();
    Repository { id: Bytes::from(id), name: "game".to_string(), default_branch_name: "main".to_string(), ..Default::default() }
}

/// [`fixture`]; when `public`, with the anonymous client configured and, in place of `REPO`, the public repository
/// `REPO_DENIED` the user holds no grant on, which the portal opens with the anonymous token.
async fn serve(locks: Vec<Value>, public: bool) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        if public {
            issuer.set_public(&[REPO_DENIED]);
            state.public = vec![repository(REPO_DENIED)];
        } else {
            state.repositories = vec![repository(REPO)];
        }
        state.branches =
            vec![Branch { id: branch_id("main"), name: "main".to_string(), latest: Bytes::from_static(&[1; 32]), ..Default::default() }];
    }
    let gateway = FakeGateway::over(&fake);
    gateway.state.lock().unwrap().locks = locks;
    let addr = fake.serve(None).await;
    let served = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{served}"));
    if public {
        vars.insert(config::PUBLIC_CLIENT_ID, PUBLIC_CLIENT_ID.to_string());
        vars.insert(config::PUBLIC_CLIENT_SECRET, PUBLIC_CLIENT_SECRET.to_string());
    }
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login { access_token: issuer.mint_login(), refresh_token: None, expires };
    let cookie = random_token();
    let session = Session::new(PLAYER_ID.to_string(), HANDLE.to_string(), login);
    portal.sessions.insert(cookie.clone(), session, expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture { _issuer: issuer, app, cookie, gateway }
}

impl Fixture {
    /// The status and body of `path`.
    async fn page(&self, path: &str) -> (StatusCode, String) {
        let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        let response = self.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// The `lore.locks` calls the gateway took.
    fn locks_calls(&self) -> Vec<Call> {
        self.gateway.calls().into_iter().filter(|c| c.path == format!("/lore/repositories/{REPO}/locks/list")).collect()
    }
}

/// `href` as minijinja escapes it in an attribute.
fn escaped(href: &str) -> String {
    href.replace('&', "&amp;").replace('/', "&#x2f;")
}

/// Asserts the table of `page` holds exactly the rows of `shown` among `paths`.
fn rows(page: &str, paths: &[&str], shown: &[&str]) {
    for path in paths {
        let row = format!(r#"<span class="mono">{path}</span>"#);
        assert_eq!(page.contains(&row), shown.contains(path), "{path}: {page}");
    }
}

const PATHS: [&str; 3] = ["Mine.umap", "Bobs.umap", "Operators.umap"];

fn three() -> Vec<Value> {
    vec![
        lock("Mine.umap", "main", me(), false),
        lock("Bobs.umap", "feature/x", bob(), true),
        lock("Operators.umap", "main", (OPERATOR, ""), false),
    ]
}

#[tokio::test]
async fn each_filter_keeps_its_rows_of_one_every_branch_read_and_draws_its_tab_on() {
    let cases = [
        ("all", &PATHS[..]),
        ("mine", &["Mine.umap"][..]),
        ("stale", &["Bobs.umap"][..]),
        ("nonsense", &PATHS[..]),
    ];
    for (filter, shown) in cases {
        let f = fixture(three()).await;
        let (status, page) = f.page(&format!("/r/{REPO}/locks?filter={filter}")).await;
        assert_eq!(status, StatusCode::OK, "{filter}: {page}");
        rows(&page, &PATHS, shown);
        let calls = f.locks_calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].body, json!({ "branch": "", "cursor": "", "limit": 100 }), "{filter}: every branch");
        let on = if filter == "nonsense" { "all" } else { filter };
        let tab = format!(r#"class="on" href="{}""#, escaped(&format!("/r/{REPO}/locks?filter={on}")));
        assert!(page.contains(&tab), "{filter}: {tab} missing: {page}");
        assert!(page.contains(&format!(r#"class="tab on" href="{}""#, escaped(&format!("/r/{REPO}")) + "/locks")), "{page}");
        assert!(!page.contains(r#"class="count">3"#), "{filter}: the filters carry no counts: {page}");
    }
}

#[tokio::test]
async fn the_mine_and_stale_filters_keep_rows_of_the_page_read_only_and_page_on_with_the_filter() {
    let locks = vec![
        lock("Bobs.umap", "main", bob(), true),
        lock("Mine.umap", "main", me(), false),
        lock("Later.umap", "main", me(), true),
    ];
    for (filter, shown) in [("mine", "Mine.umap"), ("stale", "Bobs.umap")] {
        let f = fixture(locks.clone()).await;
        f.gateway.state.lock().unwrap().page = 2;
        let (status, page) = f.page(&format!("/r/{REPO}/locks?filter={filter}")).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        rows(&page, &["Bobs.umap", "Mine.umap", "Later.umap"], &[shown]);
        assert!(page.contains("Showing 1 of the 2 locks on this page"), "{filter}: {page}");
        let next = escaped(&format!("/r/{REPO}/locks?filter={filter}&cursor=2"));
        assert!(page.contains(&format!(r#"href="{next}">Next"#)), "{filter}: {next} missing: {page}");
    }
}

#[tokio::test]
async fn a_page_with_more_behind_it_links_next_and_the_next_page_reads_from_the_cursor_and_links_first() {
    let f = fixture(three()).await;
    f.gateway.state.lock().unwrap().page = 2;
    let (_, first) = f.page(&format!("/r/{REPO}/locks")).await;
    rows(&first, &PATHS, &["Mine.umap", "Bobs.umap"]);
    let next = format!("/r/{REPO}/locks?filter=all&cursor=2");
    assert!(first.contains(&format!(r#"href="{}">Next"#, escaped(&next))), "{first}");
    assert!(first.contains(r#"disabled>First"#), "{first}");

    let (status, second) = f.page(&next).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    rows(&second, &PATHS, &["Operators.umap"]);
    assert!(second.contains(&format!(r#"href="{}">First"#, escaped(&format!("/r/{REPO}/locks?filter=all")))), "{second}");
    assert!(second.contains(r#"disabled>Next"#), "{second}");
    let cursors: Vec<Value> = f.locks_calls().iter().map(|c| c.body["cursor"].clone()).collect();
    assert_eq!(cursors, vec![json!(""), json!("2")]);
}

#[tokio::test]
async fn an_unavailable_read_shows_the_locks_unknown_and_never_that_there_are_none() {
    for filter in ["all", "mine", "stale"] {
        let f = fixture(three()).await;
        f.gateway.state.lock().unwrap().locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "no bridge".to_string()));
        let (status, page) = f.page(&format!("/r/{REPO}/locks?filter={filter}")).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert!(page.contains("Locks unknown"), "{filter}: {page}");
        for none in ["No locks", "None of the locks", "Showing", "<table"] {
            assert!(!page.contains(none), "{filter}: unread locks read as {none:?}: {page}");
        }
    }
    let f = fixture(Vec::new()).await;
    let (_, empty) = f.page(&format!("/r/{REPO}/locks")).await;
    assert!(empty.contains("No locks") && !empty.contains("Locks unknown"), "a read with no rows: {empty}");
}

#[tokio::test]
async fn a_repository_the_user_cannot_read_is_not_found() {
    let f = fixture(three()).await;
    let (status, page) = f.page(&format!("/r/{OTHER}/locks")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not listed: {page}");
    assert!(f.locks_calls().is_empty(), "no read for an unlisted repository");

    let f = fixture(three()).await;
    f.gateway.state.lock().unwrap().locks_status = Some((StatusCode::NOT_FOUND, "no read".to_string()));
    let (status, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "lore.locks answered NotFound: {page}");
    assert!(!page.contains("Locks unknown"), "{page}");
}

#[tokio::test]
async fn a_signed_in_user_with_no_grant_on_a_public_repository_reads_its_locks_through_lore_public_locks() {
    let f = serve(three(), true).await;
    let (status, page) = f.page(&format!("/r/{REPO_DENIED}/locks")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &PATHS, &PATHS);
    let reads: Vec<_> =
        f.gateway.calls().into_iter().filter(|c| c.path.ends_with("/locks/list")).map(|c| (c.path, c.bearer)).collect();
    assert_eq!(reads, [(format!("/lore/public/repositories/{REPO_DENIED}/locks/list"), None)]);
}

#[tokio::test]
async fn an_owner_without_a_handle_shows_the_owner_id_and_the_viewers_own_lock_says_so() {
    let f = fixture(three()).await;
    let (_, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert!(page.contains(&format!("{OPERATOR}</span>")), "{page}");
    assert!(page.contains("Bob#5678</span>"), "{page}");
    assert!(page.contains(&format!("{HANDLE} (you)</span>")), "{page}");
    assert!(!page.contains("Bob#5678 (you)"), "{page}");
}

#[tokio::test]
async fn only_a_stale_lock_carries_the_stale_badge() {
    let f = fixture(three()).await;
    let (_, page) = f.page(&format!("/r/{REPO}/locks")).await;
    let badge = r#"<span class="badge warn">stale</span>"#;
    assert_eq!(page.matches(badge).count(), 1, "{page}");
    assert!(page.contains(&format!(r#"<span class="mono">Bobs.umap</span> {badge}"#)), "{page}");
    assert_eq!(page.matches(r#"<tr class="stale-row">"#).count(), 1, "{page}");
    assert!(page.contains(&format!(r#"<span class="ref">{}</span>"#, escaped("feature/x"))), "the row's branch: {page}");
}
