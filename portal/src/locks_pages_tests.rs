//! The repository locks page end to end over the fake issuer, the fake loreserver and the fake gateway: each filter and
//! the `lore.locks` call it sends, the mine and stale filters applied to the page read only, the cursor and its links,
//! the locks-unknown state of a failed read, an unreadable repository, an owner without a handle and the stale badge.
//! The my locks page: the merge request matched by repository and branch name with one `review.list` and one branch
//! listing per repository, the locks-unknown state, a failed `review.list`, a failed branch listing, a cut
//! `review.list`, a deleted source branch, the cursor and the stale banner naming the oldest stale file and its age.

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
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, REPO_DENIED, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::merge_request_pages::tests::{branch_hex, branch_id};
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO: &str = "0123456789abcdef0123456789abcdef";
/// A repository the one `lore.list` page does not hold.
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const BOB: &str = "user-bob";
/// An owner id no user account has: lore sends no handle for it.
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
    (USER_ID, HANDLE)
}

fn bob() -> (&'static str, &'static str) {
    (BOB, "Bob#5678")
}

/// The portal signed in as `USER_ID` over a fake loreserver holding repository `REPO`, named `game`, with branch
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
    let session = Session::new(USER_ID.to_string(), HANDLE.to_string(), login);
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
async fn an_owner_without_a_handle_lore_users_leaves_out_shows_the_ids_prefix_and_the_viewers_own_lock_says_so() {
    let f = fixture(three()).await;
    let (_, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert!(page.contains(&format!("{}</span>", &OPERATOR[..8])) && !page.contains(OPERATOR), "{page}");
    assert!(page.contains("Bob#5678</span>"), "{page}");
    assert!(page.contains(&format!("{HANDLE} (you)</span>")), "{page}");
    assert!(!page.contains("Bob#5678 (you)"), "{page}");
}

/// The `lore.users` calls the gateway took.
fn users_calls(f: &Fixture) -> Vec<Call> {
    f.gateway.calls().into_iter().filter(|c| c.path == format!("/lore/repositories/{REPO}/users")).collect()
}

#[tokio::test]
async fn an_owner_without_a_handle_is_named_by_one_lore_users_call_for_the_unnamed_owners_alone() {
    let mut locks = three();
    locks.push(lock("Second.umap", "main", (OPERATOR, ""), false));
    let f = fixture(locks).await;
    f.gateway.state.lock().unwrap().users =
        vec![json!({ "id": OPERATOR, "handle": "Operator#0007", "display_name": "Operator" })];
    let (status, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page.matches("Operator#0007</span>").count(), 2, "{page}");
    assert!(!page.contains(&OPERATOR[..8]), "{page}");
    let calls = users_calls(&f);
    assert_eq!(calls.len(), 1, "one lore.users call for the page");
    assert_eq!(calls[0].body, json!({ "ids": [OPERATOR] }), "only the owners lore sent no handle for, once each");
}

#[tokio::test]
async fn a_failed_lore_users_call_shows_the_ids_prefix_and_the_page_still_answers() {
    let f = fixture(three()).await;
    f.gateway.state.lock().unwrap().users_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&format!("{}</span>", &OPERATOR[..8])), "{page}");
    assert_eq!(users_calls(&f).len(), 1);
}

#[tokio::test]
async fn a_page_whose_owners_all_have_handles_reads_no_names() {
    let f = fixture(vec![lock("Bobs.umap", "main", bob(), false)]).await;
    let (status, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(users_calls(&f).is_empty());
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

/// A lock in repository `repository` (named `name`) on `path` of branch `branch`, held by the signed-in user.
fn held(repository: &str, name: &str, path: &str, branch: &str, stale: bool) -> Value {
    json!({
        "repository": repository,
        "repository_name": name,
        "branch": branch,
        "path": path,
        "owner_id": USER_ID,
        "owner_handle": HANDLE,
        "locked_at": "2026-12-01T10:00:00Z",
        "stale": stale,
    })
}

/// [`fixture`] whose loreserver also holds repository `OTHER` and branch `feature/x`, and whose review fake's caller
/// is the signed-in user.
async fn mine(locks: Vec<Value>) -> Fixture {
    let f = fixture(locks).await;
    {
        let mut lore = f.gateway.lore.state.lock().unwrap();
        lore.repositories.push(repository(OTHER));
        let x = Branch { id: branch_id("feature/x"), name: "feature/x".to_string(), latest: Bytes::from_static(&[2; 32]), ..Default::default() };
        lore.branches.push(x);
    }
    f.gateway.state.lock().unwrap().reviews.caller_id = USER_ID.to_string();
    f
}

impl Fixture {
    /// Adds a merge request on `repository` from branch `source` into `main`; answers its id.
    fn merge_request(&self, repository: &str, source: &str, title: &str, author_id: &str, state: &str) -> String {
        let mut gateway = self.gateway.state.lock().unwrap();
        let added = gateway.reviews.add(repository, &branch_hex(source), &branch_hex("main"), title, author_id, state);
        added["id"].as_str().unwrap().to_string()
    }

    fn calls_to(&self, path: &str) -> Vec<Call> {
        self.gateway.calls().into_iter().filter(|c| c.path == path).collect()
    }

    /// The fake loreserver's `BranchList` calls, by the repository (hex) each named, sorted.
    fn branch_lists(&self) -> Vec<String> {
        let seen = self.gateway.lore.seen().into_iter().filter(|seen| seen.method == "BranchList");
        let mut lists: Vec<String> = seen.map(|seen| crate::pages_history::hex(&seen.partition.unwrap_or_default())).collect();
        lists.sort();
        lists
    }
}

fn mr_link(repository: &str, id: &str, title: &str) -> String {
    format!(r#"<a href="{}">{title}</a>"#, escaped(&format!("/r/{repository}/mr/{id}")))
}

/// `mr_link` after the merge request's `!number`, as a lock row shows it.
fn numbered_link(f: &Fixture, repository: &str, id: &str, title: &str) -> String {
    let state = f.gateway.state.lock().unwrap();
    let number = state.reviews.merge_requests.iter().find(|m| m["id"] == id).unwrap()["number"].as_i64().unwrap();
    format!(r#"<span class="mr-id">!{number}</span> {}"#, mr_link(repository, id, title))
}

#[tokio::test]
async fn each_lock_shows_the_open_merge_request_from_its_branch_with_one_review_list_and_one_listing_per_repository() {
    let f = mine(vec![
        held(REPO, "game", "Mine.umap", "feature/x", false),
        held(REPO, "game", "Also.umap", "feature/x", false),
        held(OTHER, "art", "Other.blend", "feature/x", true),
    ])
    .await;
    let here = f.merge_request(REPO, "feature/x", "Game work", USER_ID, "open");
    let there = f.merge_request(OTHER, "feature/x", "Art work", USER_ID, "open");
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page.matches(&mr_link(REPO, &here, "Game work")).count(), 2, "{page}");
    assert_eq!(page.matches(&mr_link(OTHER, &there, "Art work")).count(), 1, "{page}");
    assert_eq!(page.matches(&numbered_link(&f, REPO, &here, "Game work")).count(), 2, "{page}");
    assert_eq!(page.matches(&numbered_link(&f, OTHER, &there, "Art work")).count(), 1, "{page}");
    assert!(page.contains("1 of your locks is stale."), "{page}");
    assert!(page.contains(&format!(r#"href="{}">art</a>"#, escaped(&format!("/r/{OTHER}")))), "{page}");
    let locks = f.calls_to("/lore/my-locks/list");
    assert_eq!(locks.len(), 2, "the page's read and the shell's count: {locks:?}");
    assert!(locks.iter().all(|call| call.body == json!({ "cursor": "", "limit": 100 })), "{locks:?}");
    let lists = f.calls_to("/review/merge-requests/list");
    let mut asked: Vec<(Value, Value, Value)> =
        lists.iter().filter(|c| !c.is_shell_count(USER_ID)).map(|c| (c.body["author_id"].clone(), c.body["state"].clone(), c.body["repository"].clone())).collect();
    asked.sort_by_key(|a| a.1.to_string());
    assert_eq!(asked, [(json!(USER_ID), json!("draft"), json!("")), (json!(USER_ID), json!("open"), json!(""))], "one list of the open ones, one of the drafts");
    assert_eq!(f.branch_lists(), [REPO, OTHER], "one listing per distinct repository");
    assert!(page.contains(r#"class="nav-item active" href="/locks""#), "{page}");
}

/// [`held`] locked at `locked_at` (RFC 3339), or with no time when none.
fn held_at(path: &str, stale: bool, locked_at: Option<&str>) -> Value {
    let mut lock = held(REPO, "game", path, "main", stale);
    lock["locked_at"] = locked_at.map_or(Value::Null, |at| json!(at));
    lock
}

/// How long a lock taken at `at` (RFC 3339) has been held now, as the banner says it.
fn held_for(at: &str) -> String {
    let ago = crate::pages::ago(crate::pages::rfc3339_ms(at).unwrap(), crate::browse_pages::now_ms());
    ago.strip_suffix(" ago").unwrap().to_string()
}

const BANNER: &str = r#"<div class="banner warn">"#;

#[tokio::test]
async fn no_stale_lock_draws_no_stale_banner() {
    let f = mine(vec![held_at("Content/Fresh.umap", false, Some("2026-12-01T10:00:00Z"))]).await;
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(!page.contains(BANNER) && !page.contains("is stale.") && !page.contains("are stale."), "{page}");
}

#[tokio::test]
async fn one_stale_lock_names_its_file_and_how_long_it_has_been_held() {
    let at = "2026-11-20T10:00:00Z";
    let f = mine(vec![held_at("Content/Fresh.umap", false, Some("2026-12-01T10:00:00Z")), held_at("Content/Audio/Old.umap", true, Some(at))]).await;
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page.matches(BANNER).count(), 1, "{page}");
    let text = format!(
        r#"<b>1 of your locks is stale.</b> <span class="mono">Old.umap</span> has been locked for {}. Release it if you are no longer editing it."#,
        held_for(at)
    );
    assert!(page.contains(&text), "{page}");
    assert!(!page.contains("is stale.</b> Release"), "the count-only banner is gone: {page}");
}

#[tokio::test]
async fn several_stale_locks_name_the_oldest_and_count_the_rest() {
    let oldest = "2026-10-01T10:00:00Z";
    let f = mine(vec![
        held_at("Content/Newer.umap", true, Some("2026-11-20T10:00:00Z")),
        held_at("Content/Oldest.umap", true, Some(oldest)),
        held_at("Content/Untimed.umap", true, None),
    ])
    .await;
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let text = format!(
        r#"<b>3 of your locks are stale.</b> <span class="mono">Oldest.umap</span> has been locked for {}; 2 more are stale. Release them if you are no longer editing them."#,
        held_for(oldest)
    );
    assert!(page.contains(&text), "{page}");

    let f = mine(vec![held_at("Content/A.umap", true, Some("2026-11-20T10:00:00Z")), held_at("Content/B.umap", true, Some(oldest))]).await;
    let (_, page) = f.page("/locks").await;
    assert!(page.contains(&format!(r#"<span class="mono">B.umap</span> has been locked for {}; 1 more is stale."#, held_for(oldest))), "{page}");
}

#[tokio::test]
async fn a_stale_lock_with_no_time_is_named_without_an_age() {
    let f = mine(vec![held_at("Content/Untimed.umap", true, None)]).await;
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"<b>1 of your locks is stale.</b> <span class="mono">Untimed.umap</span> is held past its stale age. Release it"#), "{page}");
    assert!(!page.contains("has been locked for"), "{page}");
}

#[tokio::test]
async fn a_lock_whose_branch_holds_only_a_draft_links_the_draft() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "feature/x", false)]).await;
    let draft = f.merge_request(REPO, "feature/x", "Draft work", USER_ID, "open");
    f.gateway.state.lock().unwrap().reviews.merge_requests.iter_mut().find(|m| m["id"] == draft.as_str()).unwrap()["draft"] = json!(1);
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page.matches(&mr_link(REPO, &draft, "Draft work")).count(), 1, "{page}");
    assert!(!page.contains(r#"<span class="dim">None</span>"#), "{page}");
}

#[tokio::test]
async fn a_drafts_list_with_more_behind_it_shows_an_unmatched_lock_unknown_never_none() {
    let f = mine(vec![held(REPO, "game", "Main.umap", "main", false)]).await;
    for i in 0..=super::MERGE_REQUEST_PAGE {
        let id = f.merge_request(OTHER, "feature/x", &format!("Art {i}"), USER_ID, "open");
        f.gateway.state.lock().unwrap().reviews.merge_requests.iter_mut().find(|m| m["id"] == id.as_str()).unwrap()["draft"] = json!(1);
    }
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"<span class="dim">Unknown</span>"#), "{page}");
    assert!(!page.contains(r#"<span class="dim">None</span>"#), "{page}");
}

#[tokio::test]
async fn a_lock_on_another_branch_or_repository_than_the_merge_request_shows_none() {
    let f = mine(vec![held(REPO, "game", "Main.umap", "main", false), held(OTHER, "art", "Other.blend", "feature/x", false)]).await;
    f.merge_request(REPO, "feature/x", "Game work", USER_ID, "open");
    f.merge_request(REPO, "main", "Not mine", BOB, "open");
    f.merge_request(OTHER, "feature/x", "Closed", USER_ID, "closed");
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Main.umap", "Other.blend"], &["Main.umap", "Other.blend"]);
    assert!(!page.contains("&#x2f;mr&#x2f;"), "{page}");
    assert_eq!(page.matches(r#"<span class="dim">None</span>"#).count(), 2, "{page}");
    assert_eq!(f.branch_lists(), [REPO], "OTHER holds no open merge request of the user");
}

#[tokio::test]
async fn an_unavailable_locks_read_shows_locks_unknown_never_no_locks() {
    let f = mine(Vec::new()).await;
    f.gateway.state.lock().unwrap().locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Locks unknown"), "{page}");
    assert!(!page.contains("No locks"), "{page}");
}

#[tokio::test]
async fn a_failed_review_list_still_lists_the_locks_with_the_merge_request_unknown() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "feature/x", false)]).await;
    f.merge_request(REPO, "feature/x", "Game work", USER_ID, "open");
    f.gateway.state.lock().unwrap().review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine.umap"], &["Mine.umap"]);
    assert!(page.contains(r#"<span class="dim">Unknown</span>"#), "{page}");
    assert!(!page.contains("Game work") && !page.contains(r#"<span class="dim">None</span>"#), "{page}");
    assert!(f.branch_lists().is_empty());
}

#[tokio::test]
async fn a_failed_branch_listing_shows_the_merge_request_unknown_never_none() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "feature/x", false)]).await;
    f.merge_request(REPO, "feature/x", "Game work", USER_ID, "open");
    f.gateway.lore.state.lock().unwrap().refuse_method = Some(("BranchList", tonic::Code::Unavailable));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine.umap"], &["Mine.umap"]);
    assert!(page.contains(r#"<span class="dim">Unknown</span>"#), "{page}");
    assert!(!page.contains("Game work") && !page.contains(r#"<span class="dim">None</span>"#), "{page}");
    assert_eq!(f.branch_lists(), [REPO], "the listing was asked for and refused");
}

#[tokio::test]
async fn a_review_list_with_more_behind_it_shows_an_unmatched_lock_unknown_never_none() {
    let f = mine(vec![held(REPO, "game", "Main.umap", "main", false)]).await;
    for i in 0..=super::MERGE_REQUEST_PAGE {
        f.merge_request(OTHER, "feature/x", &format!("Art {i}"), USER_ID, "open");
    }
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Main.umap"], &["Main.umap"]);
    assert!(page.contains(r#"<span class="dim">Unknown</span>"#), "{page}");
    assert!(!page.contains(r#"<span class="dim">None</span>"#), "{page}");
}

#[tokio::test]
async fn a_deleted_source_branch_in_a_full_listing_leaves_the_other_locks_of_the_repository_known() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "feature/x", false), held(REPO, "game", "Main.umap", "main", false)]).await;
    let here = f.merge_request(REPO, "feature/x", "Game work", USER_ID, "open");
    f.merge_request(REPO, "gone", "Deleted branch", USER_ID, "open");
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine.umap", "Main.umap"], &["Mine.umap", "Main.umap"]);
    assert_eq!(page.matches(&mr_link(REPO, &here, "Game work")).count(), 1, "{page}");
    assert_eq!(page.matches(r#"<span class="dim">None</span>"#).count(), 1, "{page}");
    assert!(!page.contains(r#"<span class="dim">Unknown</span>"#) && !page.contains("Deleted branch"), "{page}");
}

#[tokio::test]
async fn the_next_link_carries_the_cursor_and_the_next_page_reads_from_it() {
    let f = mine(vec![
        held(REPO, "game", "One.umap", "main", false),
        held(REPO, "game", "Two.umap", "main", false),
        held(REPO, "game", "Three.umap", "main", false),
    ])
    .await;
    f.gateway.state.lock().unwrap().page = 2;
    let (_, first) = f.page("/locks").await;
    rows(&first, &["One.umap", "Two.umap", "Three.umap"], &["One.umap", "Two.umap"]);
    assert!(first.contains(&format!(r#"href="{}">Next"#, escaped("/locks?cursor=2"))), "{first}");
    let (status, second) = f.page("/locks?cursor=2").await;
    assert_eq!(status, StatusCode::OK, "{second}");
    rows(&second, &["One.umap", "Two.umap", "Three.umap"], &["Three.umap"]);
    assert!(f.calls_to("/lore/my-locks/list").iter().any(|call| call.body["cursor"] == "2"), "the second page read from the cursor");
    assert!(second.contains(&format!(r#"href="{}">First"#, escaped("/locks"))), "{second}");
}

impl Fixture {
    /// Cuts the loreserver's branch listing just before `feature/x`: fillers fill it to its cap, so `feature/x` streams
    /// past it and only a read by id names it.
    fn cut_before_x(&self) {
        let mut lore = self.gateway.lore.state.lock().unwrap();
        let x = lore.branches.iter().position(|branch| branch.name == "feature/x").unwrap();
        let x = lore.branches.remove(x);
        let fillers = crate::lore::LISTING_CAP - lore.branches.len();
        let filler = |i: usize| {
            let name = format!("filler{i:04}");
            Branch { id: branch_id(&name), name, latest: Bytes::from_static(&[1; 32]), ..Default::default() }
        };
        lore.branches.extend((0..fillers).map(filler));
        lore.branches.push(x);
    }

    /// The fake loreserver's `BranchGet` calls.
    fn branch_reads(&self) -> usize {
        self.gateway.lore.seen().into_iter().filter(|seen| seen.method == "BranchGet").count()
    }
}

#[tokio::test]
async fn a_lock_on_a_branch_past_a_cut_listing_links_its_merge_request_with_one_read_by_id() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "feature/x", false)]).await;
    let here = f.merge_request(REPO, "feature/x", "Game work", USER_ID, "open");
    f.cut_before_x();
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine.umap"], &["Mine.umap"]);
    assert_eq!(page.matches(&mr_link(REPO, &here, "Game work")).count(), 1, "{page}");
    assert!(!page.contains(r#"<span class="dim">Unknown</span>"#), "{page}");
    assert_eq!(f.branch_reads(), 1, "one read by id, for feature/x only");
}

#[tokio::test]
async fn a_refused_read_past_a_cut_listing_shows_the_merge_request_unknown_never_none_and_is_not_retried() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "feature/x", false)]).await;
    f.merge_request(REPO, "feature/x", "Game work", USER_ID, "open");
    f.cut_before_x();
    f.gateway.lore.state.lock().unwrap().refuse_method = Some(("BranchGet", tonic::Code::Unavailable));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine.umap"], &["Mine.umap"]);
    assert!(page.contains(r#"<span class="dim">Unknown</span>"#), "{page}");
    assert!(!page.contains("Game work") && !page.contains(r#"<span class="dim">None</span>"#), "{page}");
    assert_eq!(f.branch_reads(), 1, "one read, never retried");
}

#[tokio::test]
async fn the_locks_foot_shows_the_page_of_the_repositorys_lock_count_and_the_tab_counts_it() {
    let f = fixture(three()).await;
    f.gateway.state.lock().unwrap().row.insert("locks".to_string(), json!(14));
    let (status, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"Showing 3 of 14 locks in <span class="mono">game</span>."#), "{page}");
    assert!(page.contains(r#"Locks <span class="count">14</span></a>"#), "{page}");
}

#[tokio::test]
async fn a_bridge_count_below_the_listed_locks_leaves_the_foot_without_a_total() {
    let f = fixture(three()).await;
    f.gateway.state.lock().unwrap().row.insert("locks".to_string(), json!(2));
    let (status, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"Showing 3 locks in <span class="mono">game</span>."#), "{page}");
    assert!(!page.contains("Showing 3 of 2"), "{page}");
}

#[tokio::test]
async fn without_the_bridges_count_the_locks_foot_has_no_total_and_the_tab_no_count() {
    let f = fixture(three()).await;
    let (status, page) = f.page(&format!("/r/{REPO}/locks")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(r#"Showing 3 locks in <span class="mono">game</span>."#), "{page}");
    assert!(page.contains(">Locks</a>") && !page.contains(" of 14 "), "{page}");
}

#[tokio::test]
async fn the_my_locks_subtitle_counts_the_repositories_lore_list_names() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "main", false)]).await;
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Locks you hold across the 2 repositories you can read."), "{page}");
    let f = fixture(vec![held(REPO, "game", "Mine.umap", "main", false)]).await;
    let (_, page) = f.page("/locks").await;
    assert!(page.contains("Locks you hold across the 1 repository you can read."), "{page}");
}

#[tokio::test]
async fn a_cut_lore_list_counts_the_my_locks_subtitle_as_the_cap_and_more() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "main", false)]).await;
    {
        let mut lore = f.gateway.lore.state.lock().unwrap();
        let fillers = crate::lore::LISTING_CAP + 1 - lore.repositories.len();
        for i in 0..fillers {
            let mut filler = repository(&format!("{:032x}", 0xf000_0000_u64 + i as u64));
            filler.name = format!("filler-{i}");
            lore.repositories.push(filler);
        }
    }
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let cap = crate::lore::LISTING_CAP;
    assert!(page.contains(&format!("Locks you hold across the {cap}+ repositories you can read.")), "{page}");
}

#[tokio::test]
async fn a_failed_lore_list_leaves_the_my_locks_subtitle_without_a_count() {
    let f = mine(vec![held(REPO, "game", "Mine.umap", "main", false)]).await;
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/locks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Locks you hold across the repositories you can read."), "{page}");
    assert!(page.contains("Mine.umap"), "the locks still list: {page}");
}
