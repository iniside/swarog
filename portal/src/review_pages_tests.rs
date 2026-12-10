//! The merge request lists end to end over the fake issuer, the fake loreserver and the fake gateway: each state tab
//! and filter of the cross-repository list with the `review.list` filters it sends, the tab and filter counts,
//! repository names from the one `lore.list` page, a repository's own list and its tab count, the retry page when
//! `review.list` is unavailable, a query that names nothing known and the sign-in redirect.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::{Branch, Repository};
use serde_json::json;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, PLAYER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO: &str = "0123456789abcdef0123456789abcdef";
/// A repository the one `lore.list` page does not hold.
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const BOB: &str = "player-bob";

struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    cookie: String,
    session: Arc<Session>,
    gateway: FakeGateway,
}

/// A fake loreserver holding repository `REPO`, named `game`, with branch `main`.
fn lore() -> FakeLore {
    let fake = FakeLore::default();
    let mut state = fake.state.lock().unwrap();
    let id: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&REPO[i * 2..i * 2 + 2], 16).unwrap()).collect();
    state.repositories = vec![Repository {
        id: Bytes::from(id),
        name: "game".to_string(),
        default_branch_name: "main".to_string(),
        ..Default::default()
    }];
    state.branches = vec![Branch {
        id: Bytes::from_static(b"main-id"),
        name: "main".to_string(),
        latest: Bytes::from_static(&[1; 32]),
        ..Default::default()
    }];
    drop(state);
    fake
}

/// The portal signed in as `PLAYER_ID`, over a gateway holding five merge requests: in `REPO` "Mine open" and
/// "Mine merged" by the player, "Other open" by Bob, and by Bob with the player as reviewer "Review open" in `OTHER`
/// and "Review closed" in `REPO`.
async fn fixture() -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let gateway = FakeGateway::over(&fake);
    {
        let mut state = gateway.state.lock().unwrap();
        let reviews = &mut state.reviews;
        reviews.caller_id = PLAYER_ID.to_string();
        reviews.players = vec![(PLAYER_ID.to_string(), HANDLE.to_string()), (BOB.to_string(), "Bob#5678".to_string())];
        reviews.add(REPO, "feature/mine", "main", "Mine open", PLAYER_ID, "open");
        reviews.add(REPO, "feature/done", "main", "Mine merged", PLAYER_ID, "merged");
        reviews.add(REPO, "feature/other", "main", "Other open", BOB, "open");
        for (repository, title, state) in [(OTHER, "Review open", "open"), (REPO, "Review closed", "closed")] {
            let added = reviews.add(repository, "feature/ask", "main", title, BOB, state);
            let id = added["id"].as_str().unwrap().to_string();
            let reviewer = json!({ "player_id": PLAYER_ID, "handle": HANDLE, "state": "pending" });
            reviews.reviewers.insert(id, vec![reviewer]);
        }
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
    let session = Session::new(PLAYER_ID.to_string(), HANDLE.to_string(), login);
    portal.sessions.insert(cookie.clone(), session.clone(), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture { _issuer: issuer, app, cookie, session, gateway }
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

    /// The `review.list` calls the gateway took.
    fn lists(&self) -> Vec<Call> {
        self.gateway.calls().into_iter().filter(|c| c.path.ends_with("/review/merge-requests/list")).collect()
    }

    /// The one `review.list` call that read the page's rows (limit 50).
    fn listed(&self) -> Call {
        let mut rows: Vec<Call> = self.lists().into_iter().filter(|c| c.body["limit"] == 50).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows.remove(0)
    }

    fn unavailable(&self) {
        let down = (StatusCode::SERVICE_UNAVAILABLE, "review backend down".to_string());
        self.gateway.state.lock().unwrap().review_status = Some(down);
    }
}

fn field(call: &Call, key: &str) -> String {
    call.body[key].as_str().unwrap_or_default().to_string()
}

/// `href` as minijinja escapes it in an attribute.
fn escaped(href: &str) -> String {
    href.replace('&', "&amp;").replace('/', "&#x2f;")
}

const TITLES: [&str; 5] = ["Mine open", "Mine merged", "Other open", "Review open", "Review closed"];

/// Asserts the list of `page`, the Recently merged panel left out, holds exactly the merge requests `shown` of
/// [`TITLES`].
fn rows(page: &str, shown: &[&str]) {
    let list = page.split("Recently merged").next().unwrap();
    for title in TITLES {
        assert_eq!(list.contains(&format!(">{title}</a>")), shown.contains(&title), "{title}: {page}");
    }
}

#[tokio::test]
async fn each_tab_and_filter_lists_its_merge_requests_and_sends_the_players_id_as_its_filter() {
    let cases = [
        ("open", "review", &["Review open"][..], PLAYER_ID, ""),
        ("closed", "review", &["Review closed"][..], PLAYER_ID, ""),
        ("open", "mine", &["Mine open"][..], "", PLAYER_ID),
        ("merged", "mine", &["Mine merged"][..], "", PLAYER_ID),
        ("open", "all", &["Mine open", "Other open", "Review open"][..], "", ""),
        ("merged", "all", &["Mine merged"][..], "", ""),
        ("closed", "all", &["Review closed"][..], "", ""),
    ];
    for (tab, who, shown, reviewer, author) in cases {
        let f = fixture().await;
        let (status, page) = f.page(&format!("/merge-requests?tab={tab}&who={who}")).await;
        assert_eq!(status, StatusCode::OK, "{tab} {who}: {page}");
        rows(&page, shown);
        let listed = f.listed();
        assert_eq!(field(&listed, "state"), tab, "{listed:?}");
        assert_eq!(field(&listed, "reviewer_id"), reviewer, "{tab} {who}: {listed:?}");
        assert_eq!(field(&listed, "author_id"), author, "{tab} {who}: {listed:?}");
        assert_eq!(field(&listed, "repository"), "", "{listed:?}");
        let on_tab = format!(r#"class="tab on" href="{}""#, escaped(&format!("/merge-requests?tab={tab}&who={who}")));
        assert!(page.contains(&on_tab), "{tab} {who}: {page}");
        assert_eq!(page.matches(r#"class="tab on""#).count(), 1, "{page}");
        let on_who = format!(r#"<a class="on" href="{}""#, escaped(&format!("/merge-requests?tab={tab}&who={who}")));
        assert!(page.contains(&on_who), "{tab} {who}: {page}");
        assert_eq!(page.matches(r#"<a class="on""#).count(), 1, "{page}");
    }
}

#[tokio::test]
async fn the_tabs_count_the_asked_filter_and_each_filter_button_counts_the_asked_tab() {
    let f = fixture().await;
    let (_, page) = f.page("/merge-requests?tab=open&who=mine").await;
    for (tab, count) in [("Open", 1), ("Merged", 1), ("Closed", 0)] {
        assert!(page.contains(&format!(r#"{tab} <span class="count">{count}</span>"#)), "{tab}: {page}");
    }
    for (button, count) in [("Review requested", 1), ("Mine", 1), ("All open", 3)] {
        assert!(page.contains(&format!("{button} {count}</a>")), "{button}: {page}");
    }
    let (_, page) = f.page("/merge-requests?tab=closed&who=all").await;
    for (tab, count) in [("Open", 3), ("Merged", 1), ("Closed", 1)] {
        assert!(page.contains(&format!(r#"{tab} <span class="count">{count}</span>"#)), "{tab}: {page}");
    }
    for (button, count) in [("Review requested", 1), ("Mine", 0), ("All closed", 1)] {
        assert!(page.contains(&format!("{button} {count}</a>")), "{button}: {page}");
    }
}

#[tokio::test]
async fn a_cross_row_names_its_repository_from_the_one_list_page_or_shows_its_id() {
    let f = fixture().await;
    let (_, page) = f.page("/merge-requests?tab=open&who=all").await;
    assert!(page.contains(r#"<span class="mono">game</span> · "#), "{page}");
    assert!(page.contains(&format!(r#"<span class="mono">{OTHER}</span> · "#)), "{page}");
    assert!(!page.contains(&format!(r#"<span class="mono">{REPO}</span> · "#)), "{page}");
    let names: Vec<Call> = f.gateway.calls().into_iter().filter(|c| c.path == "/lore/repositories/list").collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert_eq!(names[0].body["limit"], 100, "{names:?}");
    assert!(page.contains("Across the 1 repository you can read"), "{page}");
}

#[tokio::test]
async fn a_query_naming_no_known_tab_or_filter_is_open_and_review_requested() {
    for query in ["", "?tab=nope&who=zzz", "?tab=open&tab=merged"] {
        let f = fixture().await;
        let (status, page) = f.page(&format!("/merge-requests{query}")).await;
        assert_eq!(status, StatusCode::OK, "{query}: {page}");
        rows(&page, &["Review open"]);
        let listed = f.listed();
        assert_eq!((field(&listed, "state"), field(&listed, "reviewer_id")), ("open".to_string(), PLAYER_ID.to_string()));
        let on_tab = format!(r#"class="tab on" href="{}""#, escaped("/merge-requests?tab=open&who=review"));
        assert!(page.contains(&on_tab), "{page}");
        assert!(page.contains("Recently merged"), "{query}: {page}");
    }
}

#[tokio::test]
async fn a_repositorys_list_sends_its_id_and_its_tab_counts_the_open_merge_requests() {
    let f = fixture().await;
    let (status, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine open", "Other open"]);
    let listed = f.listed();
    assert_eq!((field(&listed, "repository"), field(&listed, "state")), (REPO.to_string(), "open".to_string()));
    assert_eq!((field(&listed, "reviewer_id"), field(&listed, "author_id")), (String::new(), String::new()));
    assert!(page.contains(r#"Merge requests <span class="count">2</span>"#), "{page}");
    assert!(!page.contains(r#"<span class="mono">game</span> · "#), "{page}");
    let (_, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=closed")).await;
    rows(&page, &["Review closed"]);
    assert!(page.contains(r#"Merge requests <span class="count">2</span>"#), "{page}");
}

#[tokio::test]
async fn the_repository_tab_bar_shows_the_open_count_and_no_number_when_the_count_fails() {
    let f = fixture().await;
    let (status, page) = f.page(&format!("/r/{REPO}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"Merge requests <span class="count">2</span></a>"#), "{page}");
    f.unavailable();
    let (status, page) = f.page(&format!("/r/{REPO}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let uncounted = format!(r#"href="{}/merge-requests">Merge requests</a>"#, escaped(&format!("/r/{REPO}")));
    assert!(page.contains(&uncounted), "{page}");
}

#[tokio::test]
async fn an_unavailable_review_list_is_the_retry_page_without_the_error_or_the_token() {
    for path in ["/merge-requests".to_string(), format!("/r/{REPO}/merge-requests")] {
        let f = fixture().await;
        f.unavailable();
        let (status, page) = f.page(&path).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {page}");
        assert!(page.contains("Lore is not answering"), "{path}: {page}");
        assert!(!page.contains("review backend down"), "{path}: {page}");
        let token = f.session.login.lock().await.access_token.clone();
        assert!(!page.contains(&token), "{path}: {page}");
    }
}

#[tokio::test]
async fn a_list_without_a_session_goes_to_sign_in() {
    let f = fixture().await;
    for (path, next) in [
        ("/merge-requests?tab=merged".to_string(), "%2Fmerge-requests%3Ftab%3Dmerged".to_string()),
        (format!("/r/{REPO}/merge-requests"), format!("%2Fr%2F{REPO}%2Fmerge-requests")),
    ] {
        let response = f.app.clone().oneshot(Request::get(&path).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        let location = response.headers().get(header::LOCATION).unwrap().to_str().unwrap();
        assert_eq!(location, format!("/login?next={next}"), "{path}");
    }
    assert!(f.lists().is_empty());
}
