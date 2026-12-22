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
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&REPO[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        state.repositories = vec![Repository {
            id: Bytes::from(id),
            name: "game".to_string(),
            default_branch_name: "main".to_string(),
            ..Default::default()
        }];
        state.branches = ["main", "feature/ask", "feature/mine", "feature/other"]
            .into_iter()
            .map(|name| Branch {
                id: branch_id(name),
                name: name.to_string(),
                latest: Bytes::from_static(&[1; 32]),
                ..Default::default()
            })
            .collect();
    }
    let gateway = FakeGateway::over(&fake);
    {
        let mut state = gateway.state.lock().unwrap();
        state.locks = locks;
        let reviews = &mut state.reviews;
        reviews.caller_id = USER_ID.to_string();
        reviews.users = vec![
            (USER_ID.to_string(), HANDLE.to_string()),
            (BOB.to_string(), "Bob#5678".to_string()),
        ];
        let asked = reviews.add(
            REPO,
            &branch_hex("feature/ask"),
            &branch_hex("main"),
            "Asked of me",
            BOB,
            "open",
        );
        let reviewer = json!({ "user_id": USER_ID, "handle": HANDLE, "state": "requested" });
        reviews
            .reviewers
            .insert(asked["id"].as_str().unwrap().to_string(), vec![reviewer]);
        reviews.add(
            REPO,
            &branch_hex("feature/mine"),
            &branch_hex("main"),
            "Mine open",
            USER_ID,
            "open",
        );
        reviews.add(
            REPO,
            &branch_hex("feature/other"),
            &branch_hex("main"),
            "Other open",
            BOB,
            "open",
        );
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
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires,
    };
    let cookie = random_token();
    portal.sessions.insert(
        cookie.clone(),
        Session::new(USER_ID.to_string(), HANDLE.to_string(), login),
        expires,
        now,
    );
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        _issuer: issuer,
        app,
        cookie,
        gateway,
    }
}

impl Fixture {
    async fn home(&self) -> (StatusCode, String) {
        self.home_at("/").await
    }

    /// The home at `path` ("/?activity=agents").
    async fn home_at(&self, path: &str) -> (StatusCode, String) {
        let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap().replace("&#x2f;", "/"))
    }

    /// The calls to `path` that read a panel's rows (limit 10), not the shell's counts.
    fn panel_calls(&self, path: &str) -> Vec<Call> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.ends_with(path) && c.body["limit"] == 10)
            .collect()
    }
}

/// The part of `page` from the panel titled `title` to the next panel.
fn panel<'p>(page: &'p str, title: &str) -> &'p str {
    let from = page
        .split_once(&format!(r#"<div class="panel-title">{title}</div>"#))
        .map_or("", |(_, rest)| rest);
    from.split_once("</section>").map_or(from, |(panel, _)| panel)
}

#[tokio::test]
async fn home_shows_the_reviews_asked_of_the_user_their_open_merge_requests_and_their_locks() {
    let f = fixture(vec![
        lock("Maps/Fresh.umap", USER_ID, false),
        lock("Maps/Old.umap", USER_ID, true),
        lock("Other.umap", BOB, false),
    ])
    .await;
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"<nav class="crumbs" aria-label="Breadcrumbs"><span class="cur">Home</span></nav>"#),
        "{page}"
    );
    assert!(page.contains("<h1>Home</h1>"), "{page}");
    assert!(
        page.contains("Reviews, merge requests and locks across your 1 repository</div>"),
        "{page}"
    );
    assert!(page.contains(r#"<a class="nav-item active" href="/">"#), "{page}");

    let review = panel(&page, "Review requested from you");
    assert!(review.contains(r#"<div class="panel-meta">1 open</div>"#), "{review}");
    assert!(
        review.contains(r#"href="/merge-requests?tab=open&amp;who=review">View all</a>"#),
        "{review}"
    );
    assert!(
        review.contains("Asked of me</a>") && review.contains("feature/ask → main") && review.contains("Bob#5678"),
        "{review}"
    );
    assert!(
        !review.contains("Mine open") && !review.contains("Other open"),
        "{review}"
    );

    let mine = panel(&page, "Your open merge requests");
    assert!(mine.contains(r#"<div class="panel-meta">1 open</div>"#), "{mine}");
    assert!(
        mine.contains("Mine open</a>") && mine.contains(r#"<span class="mono">game</span>"#),
        "{mine}"
    );
    assert!(!mine.contains("Asked of me") && !mine.contains("Other open"), "{mine}");

    let locks = panel(&page, "Your locks");
    assert!(locks.contains(r#"<div class="panel-meta">2 held</div>"#), "{locks}");
    assert!(
        locks.contains(r#"<a class="btn sm ghost" href="/locks">Manage</a>"#),
        "{locks}"
    );
    assert!(
        locks.contains("Maps/Fresh.umap</div><div class=\"dim small\">game · held "),
        "{locks}"
    );
    assert!(locks.contains(r#"Maps/Old.umap</div><div class="row small" style="gap: 6px"><span class="badge warn">Stale</span><span class="dim">game · held "#), "{locks}");
    assert!(!locks.contains("Other.umap"), "{locks}");

    let asked = f.panel_calls("/review/merge-requests/list");
    let filters: Vec<(Value, Value, Value)> = asked
        .iter()
        .map(|c| {
            (
                c.body["state"].clone(),
                c.body["reviewer_id"].clone(),
                c.body["author_id"].clone(),
            )
        })
        .collect();
    assert!(
        filters.contains(&(json!("open"), json!(USER_ID), json!(""))),
        "{filters:?}"
    );
    assert!(
        filters.contains(&(json!("open"), json!(""), json!(USER_ID))),
        "{filters:?}"
    );
    assert_eq!(filters.len(), 2, "{filters:?}");
    assert_eq!(f.panel_calls("/lorehub/my-locks/list").len(), 1);
}

#[tokio::test]
async fn a_locks_page_lore_holds_more_of_counts_its_rows_with_a_plus() {
    let held = (0..11)
        .map(|i| lock(&format!("File{i}.umap"), USER_ID, false))
        .collect();
    let f = fixture(held).await;
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let locks = panel(&page, "Your locks");
    assert!(locks.contains(r#"<div class="panel-meta">10+ held</div>"#), "{locks}");
    assert!(
        locks.contains("File9.umap") && !locks.contains("File10.umap"),
        "{locks}"
    );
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
    assert!(
        review.contains("Merge requests unknown") && !review.contains("panel-meta"),
        "{review}"
    );
    assert!(
        panel(&page, "Your open merge requests").contains("Mine open</a>"),
        "{page}"
    );
    assert!(panel(&page, "Your locks").contains("Maps/Fresh.umap"), "{page}");
    assert!(
        page.contains(crate::browse_pages::tests::STALE),
        "an unknown panel is partial: {page}"
    );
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
    assert!(
        panel(&page, "Review requested from you").contains("Asked of me</a>"),
        "{page}"
    );
    let mine = panel(&page, "Your open merge requests");
    assert!(
        mine.contains("Merge requests unknown") && !mine.contains("panel-meta"),
        "{mine}"
    );
    let locks = panel(&page, "Your locks");
    assert!(
        locks.contains("Locks unknown") && !locks.contains("panel-meta"),
        "{locks}"
    );
}

#[tokio::test]
async fn empty_panels_say_so() {
    let f = fixture(Vec::new()).await;
    f.gateway.state.lock().unwrap().reviews.merge_requests.clear();
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        panel(&page, "Review requested from you").contains("No reviews requested"),
        "{page}"
    );
    assert!(
        panel(&page, "Your open merge requests").contains("No open merge requests"),
        "{page}"
    );
    assert!(panel(&page, "Your locks").contains("No locks"), "{page}");
    assert!(
        panel(&page, "Your locks").contains(r#"<div class="panel-meta">0 held</div>"#),
        "{page}"
    );
    assert!(
        !page.contains(crate::browse_pages::tests::STALE),
        "empty panels are an answer: {page}"
    );
}

#[tokio::test]
async fn a_repository_with_no_name_read_shows_the_placeholder_never_its_id() {
    let mut nameless = lock("Maps/Fresh.umap", USER_ID, false);
    nameless["repository_name"] = json!("");
    let f = fixture(vec![nameless]).await;
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("locks across your repositories</div>"),
        "no repository count without the names: {page}"
    );
    let mine = panel(&page, "Your open merge requests");
    assert!(
        mine.contains(r#"<span class="mono">unknown repository</span>"#),
        "{mine}"
    );
    let locks = panel(&page, "Your locks");
    assert!(
        locks.contains("Maps/Fresh.umap</div><div class=\"dim small\">unknown repository · held "),
        "{locks}"
    );
    for shown in [mine, locks, panel(&page, "Review requested from you")] {
        assert!(
            !shown.contains(&format!(">{REPO}<")) && !shown.contains(&format!("{REPO} ·")),
            "{shown}"
        );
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
    assert!(
        page.contains(crate::browse_pages::tests::STALE),
        "unknown locks are partial: {page}"
    );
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
    assert!(
        locks.contains("Maps/Fresh.umap") && !locks.contains("Locks unknown"),
        "{locks}"
    );
    assert!(
        !page.contains(crate::browse_pages::tests::STALE),
        "a slow read that answers is no miss: {page}"
    );
}

#[tokio::test]
async fn repository_names_that_cannot_be_read_mark_the_home_partial() {
    let f = fixture(Vec::new()).await;
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(crate::browse_pages::tests::STALE),
        "unread names are partial: {page}"
    );
}

#[tokio::test]
async fn a_repository_past_the_first_page_of_names_is_named_by_its_own_read_and_the_home_is_whole() {
    let f = fixture(Vec::new()).await;
    {
        let other = "fedcba9876543210fedcba9876543210";
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&other[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let tools = Repository {
            id: Bytes::from(id),
            name: "tools".to_string(),
            ..Default::default()
        };
        f.gateway.lore.state.lock().unwrap().repositories.insert(0, tools);
    }
    f.gateway.state.lock().unwrap().page = 1;
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Asked of me") && page.contains("game"), "{page}");
    assert!(!page.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{page}");
    assert!(
        !page.contains(crate::browse_pages::tests::STALE),
        "a name read by id is no miss: {page}"
    );
}

/// Adds "Gone open" by the user on `REPO_DENIED`, a repository loreserver no longer holds: neither the user's exchanged
/// token nor the anonymous one opens it.
fn gone_merge_request(f: &Fixture) {
    let mut state = f.gateway.state.lock().unwrap();
    state.reviews.add(
        REPO_DENIED,
        &branch_hex("feature/mine"),
        &branch_hex("main"),
        "Gone open",
        USER_ID,
        "open",
    );
}

#[tokio::test]
async fn a_merge_request_of_a_repository_not_found_leaves_the_home_whole() {
    let f = fixture(Vec::new()).await;
    gone_merge_request(&f);
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let mine = panel(&page, "Your open merge requests");
    assert!(
        mine.contains("Gone open</a>") && mine.contains("Mine open</a>"),
        "{mine}"
    );
    assert!(
        !page.contains(crate::browse_pages::tests::STALE),
        "a repository not found is an answer: {page}"
    );
}

#[tokio::test]
async fn a_failed_branch_listing_beside_a_repository_not_found_still_marks_the_home_partial() {
    let f = fixture(Vec::new()).await;
    gone_merge_request(&f);
    f.gateway.lore.state.lock().unwrap().refuse_method = Some(("BranchList", tonic::Code::Unavailable));
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(crate::browse_pages::tests::STALE),
        "a failed listing is partial: {page}"
    );
}

/// A `lorehub.activity` push to `game`'s main by `handle` of `kind`, an agent of `of`.
fn push(at: &str, kind: &str, handle: Option<&str>, of: Option<&str>, message: &str) -> Value {
    json!({
        "repository": REPO, "repository_name": "game", "kind": "pushed", "branch_name": "main", "at": at,
        "actor_id": handle.map(|_| "user-x"), "actor_handle": handle, "actor_kind": kind, "agent_of_handle": of,
        "revision_number": 7, "revision_count": 3, "revisions_truncated": false, "message": message,
    })
}

/// A `review.activity` approval of "Asked of me" by Bob, a person.
fn approval(at: &str) -> Value {
    json!({
        "merge_request_id": "mr-1", "number": 1, "title": "Asked of me", "repository": REPO, "kind": "reviewed",
        "verdict": "approve", "actor_id": BOB, "actor_handle": "Bob#5678", "actor_kind": "person", "at": at,
    })
}

/// The fixture with an agent's push, Bob's approval and a push whose actor is unknown, newest first.
async fn with_activity() -> Fixture {
    let f = fixture(Vec::new()).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.activity = vec![
            push(
                "2026-12-17T14:08:00Z",
                "agent",
                Some("Build helper#4821"),
                Some("Aiko#1024"),
                "North gate blockout",
            ),
            push("2026-12-17T12:40:00Z", "unknown", None, None, "Keep pivot on export"),
        ];
        state.reviews.activity = vec![approval("2026-12-17T13:52:00Z")];
    }
    f
}

const AGENT_ROW: &str = r#"<b>Build helper#4821</b> <span class="badge plain">agent</span> <span class="dim small">of Aiko#1024</span> pushed 3 revisions to <span class="mono">game / main</span><div class="meta"><span class="mono">rev:7</span> North gate blockout</div>"#;
const PERSON_ROW: &str = r#"<b>Bob#5678</b> approved <a href="/r/0123456789abcdef0123456789abcdef/mr/mr-1">Asked of me</a> <span class="mr-id">!1</span>"#;
const UNKNOWN_ROW: &str = "<b>unknown user</b> pushed 3 revisions to";
const LEFT_OUT: &str = "1 row whose actor is unknown is left out. All shows it.";
const ACTIVITY: &str = "Recent activity in your repositories";

#[tokio::test]
async fn activity_merges_both_reads_newest_first_and_labels_an_agent_with_its_owner() {
    let f = with_activity().await;
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let activity = panel(&page, ACTIVITY);
    assert!(
        activity.contains(r#"<div class="panel-meta">Last 30</div>"#),
        "{activity}"
    );
    assert!(activity.contains(r#"<a class="on" href="/">All</a><a href="/?activity=agents">Agents</a><a href="/?activity=people">People</a>"#), "{activity}");
    let (agent, person, unknown) = (
        activity.find(AGENT_ROW),
        activity.find(PERSON_ROW),
        activity.find(UNKNOWN_ROW),
    );
    assert!(agent.is_some() && person.is_some() && unknown.is_some(), "{activity}");
    assert!(agent < person && person < unknown, "newest first: {activity}");
    assert!(
        !activity.contains(LEFT_OUT) && !activity.contains("could not be read"),
        "{activity}"
    );
    for path in ["/lorehub/activity", "/review/activity"] {
        let calls: Vec<Call> = f
            .gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.ends_with(path))
            .collect();
        assert_eq!(calls.len(), 1, "{path}");
        assert_eq!(calls[0].body["limit"], 30, "{path}");
    }
    assert!(!page.contains(crate::browse_pages::tests::STALE), "{page}");
}

#[tokio::test]
async fn each_filter_keeps_only_its_kind_and_notes_the_unknown_rows_left_out() {
    let f = with_activity().await;
    let (status, page) = f.home_at("/?activity=agents").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let agents = panel(&page, ACTIVITY);
    assert!(
        agents.contains(r#"<a class="on" href="/?activity=agents">Agents</a>"#),
        "{agents}"
    );
    assert!(
        agents.contains(AGENT_ROW) && !agents.contains(PERSON_ROW) && !agents.contains(UNKNOWN_ROW),
        "{agents}"
    );
    assert!(agents.contains(LEFT_OUT), "{agents}");

    let (_, page) = f.home_at("/?activity=people").await;
    let people = panel(&page, ACTIVITY);
    assert!(
        people.contains(r#"<a class="on" href="/?activity=people">People</a>"#),
        "{people}"
    );
    assert!(
        people.contains(PERSON_ROW) && !people.contains(AGENT_ROW) && !people.contains(UNKNOWN_ROW),
        "{people}"
    );
    assert!(people.contains(LEFT_OUT), "{people}");

    let (_, page) = f.home_at("/?activity=nonsense").await;
    let all = panel(&page, ACTIVITY);
    assert!(
        all.contains(r#"<a class="on" href="/">All</a>"#) && all.contains(UNKNOWN_ROW) && !all.contains(LEFT_OUT),
        "{all}"
    );
}

#[tokio::test]
async fn a_filter_with_no_row_of_its_kind_says_so_and_keeps_the_note() {
    let f = with_activity().await;
    f.gateway.state.lock().unwrap().activity.remove(0);
    let (_, page) = f.home_at("/?activity=agents").await;
    let agents = panel(&page, ACTIVITY);
    assert!(
        agents.contains("No agent activity") && agents.contains(LEFT_OUT),
        "{agents}"
    );
}

#[tokio::test]
async fn one_failed_activity_read_shows_the_other_and_marks_the_panel_partial() {
    let f = with_activity().await;
    f.gateway.state.lock().unwrap().review_activity_status =
        Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let activity = panel(&page, ACTIVITY);
    assert!(
        activity.contains("Merge request activity could not be read, so only pushes and branches are shown."),
        "{activity}"
    );
    assert!(
        activity.contains(AGENT_ROW) && !activity.contains(PERSON_ROW),
        "{activity}"
    );

    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_activity_status = None;
        state.activity_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    }
    let (_, page) = f.home().await;
    let activity = panel(&page, ACTIVITY);
    assert!(
        activity.contains("Push and branch activity could not be read, so only merge request activity is shown."),
        "{activity}"
    );
    assert!(
        activity.contains(PERSON_ROW) && !activity.contains(AGENT_ROW),
        "{activity}"
    );
}

#[tokio::test]
async fn both_failed_activity_reads_leave_only_the_activity_panel_unknown() {
    let f = with_activity().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.activity_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.review_activity_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    }
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let activity = panel(&page, ACTIVITY);
    assert!(
        activity.contains("Recent activity is unknown") && !activity.contains("panel-meta"),
        "{activity}"
    );
    assert!(
        panel(&page, "Your open merge requests").contains("Mine open</a>"),
        "{page}"
    );
}

#[tokio::test]
async fn pins_show_the_pinned_repositories_with_their_open_merge_requests() {
    let f = fixture(Vec::new()).await;
    f.gateway.state.lock().unwrap().pins = vec![REPO.to_string()];
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let pins = panel(&page, "Pinned repositories");
    assert!(pins.contains(r#"<div class="panel-meta">1</div>"#), "{pins}");
    assert!(
        pins.contains(&format!(r#"<a class="mono" href="/r/{REPO}">game</a>"#)),
        "{pins}"
    );
    assert!(pins.contains("3 open merge requests"), "{pins}");
    assert!(!page.contains("Recently pushed"), "{page}");
}

#[tokio::test]
async fn with_no_pins_the_panel_shows_the_recently_pushed_repositories() {
    let f = fixture(Vec::new()).await;
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let pushed = panel(&page, "Recently pushed");
    assert!(
        pushed.contains(r#"<div class="panel-meta">No pinned repositories</div>"#),
        "{pushed}"
    );
    assert!(
        pushed.contains(&format!(r#"<a class="mono" href="/r/{REPO}">game</a>"#)),
        "{pushed}"
    );
    assert!(
        pushed.contains("Pin a repository from its page to keep it here."),
        "{pushed}"
    );
    let counts: Vec<Call> = f
        .gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/review/merge-requests/open-counts"))
        .collect();
    assert_eq!(counts.len(), 1, "one openCounts call: {counts:?}");
    assert!(
        counts[0].body.to_string().contains(REPO),
        "the openCounts call names the row: {counts:?}"
    );
}

#[test]
fn recently_pushed_sorts_newest_push_first_then_by_name_and_keeps_ten() {
    let repository = |n: u8, at: Option<&str>| crate::lore::ListedRepository {
        id: crate::lore::RepositoryId([n; 16]),
        name: format!("r{n:02}"),
        description: None,
        topics: Vec::new(),
        registered_at: None,
        default_branch: "main".to_string(),
        public: false,
        actions: Vec::new(),
        last_push_at: at.map(str::to_string),
        last_push_handle: None,
        locks: None,
        stars: 0,
        watchers: 0,
    };
    // Twelve repositories in list order: r00 never pushed, r01..r11 pushed an hour apart, r05 and r06 at one time.
    let mut first = vec![repository(0, None)];
    for n in 1..12u8 {
        let hour = if n == 6 { 5 } else { n };
        first.push(repository(n, Some(&format!("2026-12-17T{hour:02}:00:00.000001Z"))));
    }
    let (pinned, shown) = super::pinned_or_pushed(Vec::new(), Some(&first)).unwrap();
    assert!(!pinned);
    let names: Vec<&str> = shown.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        ["r11", "r10", "r09", "r08", "r07", "r05", "r06", "r04", "r03", "r02"]
    );
}

#[tokio::test]
async fn activity_keeps_the_newest_thirty_rows_of_both_reads() {
    let f = fixture(Vec::new()).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        // 32 rows a minute apart, newest first in each read: even minutes push, odd minutes review.
        for minute in (0..32).rev() {
            let at = format!("2026-12-17T10:{minute:02}:00Z");
            if minute % 2 == 0 {
                state.activity.push(push(
                    &at,
                    "person",
                    Some("Aiko#1024"),
                    None,
                    &format!("Push {minute:02}"),
                ));
            } else {
                let mut event = approval(&at);
                event["title"] = json!(format!("Review {minute:02}"));
                state.reviews.activity.push(event);
            }
        }
    }
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let activity = panel(&page, ACTIVITY);
    for minute in 2..32 {
        let row = if minute % 2 == 0 {
            format!("Push {minute:02}</div>")
        } else {
            format!(">Review {minute:02}</a>")
        };
        assert!(activity.contains(&row), "{row} kept: {activity}");
    }
    assert!(
        !activity.contains("Push 00") && !activity.contains("Review 01"),
        "the two oldest rows are cut: {activity}"
    );
    assert!(
        activity.find("Review 31") < activity.find("Push 30"),
        "newest first: {activity}"
    );
}

#[tokio::test]
async fn rows_of_one_millisecond_sort_by_their_microseconds() {
    let f = fixture(Vec::new()).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.activity = vec![push(
            "2026-12-17T14:08:00.000100Z",
            "person",
            Some("Aiko#1024"),
            None,
            "Older push",
        )];
        state.reviews.activity = vec![approval("2026-12-17T14:08:00.000900Z")];
    }
    let (_, page) = f.home().await;
    let activity = panel(&page, ACTIVITY);
    let (review, push) = (activity.find(PERSON_ROW), activity.find("Older push"));
    assert!(review.is_some() && push.is_some(), "{activity}");
    assert!(review < push, "the later approval first: {activity}");
}

#[tokio::test]
async fn a_failed_pins_read_leaves_only_its_panel_unknown() {
    let f = fixture(Vec::new()).await;
    f.gateway.state.lock().unwrap().pinned_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        panel(&page, "Pinned repositories").contains("Pinned repositories are unknown"),
        "{page}"
    );
    assert!(
        panel(&page, "Your open merge requests").contains("Mine open</a>"),
        "{page}"
    );
}

/// The id of the merge request titled `title` in `f`'s gateway.
fn merge_request_id(f: &Fixture, title: &str) -> String {
    let state = f.gateway.state.lock().unwrap();
    let found = state
        .reviews
        .merge_requests
        .iter()
        .find(|m| m["title"] == title)
        .expect("a merge request of that title");
    found["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn the_reviewer_columns_render_from_the_lists_review_states_and_leave_the_caller_out_of_other_reviewers() {
    let f = fixture(Vec::new()).await;
    let (asked, mine) = (merge_request_id(&f, "Asked of me"), merge_request_id(&f, "Mine open"));
    {
        let mut state = f.gateway.state.lock().unwrap();
        let reviewers = &mut state.reviews.reviewers;
        reviewers
            .get_mut(&asked)
            .unwrap()
            .push(json!({ "user_id": BOB, "handle": "Bob#5678", "state": "changes_requested", "current": true }));
        reviewers.insert(
            mine.clone(),
            vec![json!({ "user_id": BOB, "handle": "Bob#5678", "state": "requested" })],
        );
    }
    let (status, page) = f.home().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let review = panel(&page, "Review requested from you");
    assert!(
        review.contains("<th>Author</th><th>Other reviewers</th><th>Updated</th>"),
        "{review}"
    );
    assert!(
        review.contains(r#"<td><span class="badge err">Bob#5678: changes requested</span></td>"#),
        "{review}"
    );
    assert!(
        !review.contains(&format!("{HANDLE}: ")),
        "the caller is not another reviewer: {review}"
    );

    let own = panel(&page, "Your open merge requests");
    assert!(
        own.contains("<th>Repository</th><th>Reviewers</th><th>Merge</th><th>Updated</th>"),
        "{own}"
    );
    assert!(own.contains(r#"<td><span class="badge plain">Bob#5678: pending</span></td><td><span class="badge plain">0 approvals</span></td>"#), "{own}");

    // An approval at the head lets the author merge under the default rules.
    f.gateway.state.lock().unwrap().reviews.reviewers.insert(
        mine,
        vec![json!({ "user_id": BOB, "handle": "Bob#5678", "state": "approved", "current": true })],
    );
    let (_, page) = f.home().await;
    let own = panel(&page, "Your open merge requests");
    assert!(own.contains(r#"<td><span class="badge ok">Bob#5678: approved</span></td><td><span class="badge ok">Ready to merge</span></td>"#), "{own}");

    let lists = f.panel_calls("/review/merge-requests/list");
    assert!(
        !lists.is_empty() && lists.iter().all(|c| c.body["with_review_state"] == true),
        "both panels ask the state: {lists:?}"
    );
}

#[tokio::test]
async fn the_merge_request_pages_never_ask_the_review_state() {
    let f = fixture(Vec::new()).await;
    for path in [
        "/merge-requests?tab=open&who=all".to_string(),
        format!("/r/{REPO}/merge-requests?tab=open"),
    ] {
        let (status, page) = f.home_at(&path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {page}");
        assert!(
            !page.contains("Other reviewers") && !page.contains("<th>Merge</th>"),
            "{path}: {page}"
        );
    }
    let lists: Vec<Call> = f
        .gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.contains("/review/merge-requests/"))
        .collect();
    assert!(!lists.is_empty(), "the pages read lists");
    assert!(
        lists.iter().all(|c| c.body.get("with_review_state").is_none()),
        "{lists:?}"
    );
}

#[tokio::test]
async fn a_pinned_row_carries_an_unpin_form_and_a_recently_pushed_row_none() {
    let f = fixture(Vec::new()).await;
    let (_, page) = f.home().await;
    assert!(!panel(&page, "Recently pushed").contains("Unpin"), "{page}");
    f.gateway.state.lock().unwrap().pins = vec![REPO.to_string()];
    let (_, page) = f.home().await;
    let pins = panel(&page, "Pinned repositories");
    assert!(
        pins.contains(&format!(
            r#"<form method="post" action="/r/{REPO}/unpin"><input type="hidden" name="csrf" value=""#
        )),
        "{pins}"
    );
    assert!(pins.contains(r#"<input type="hidden" name="back" value="/"><button class="btn sm ghost" type="submit">Unpin</button></form>"#), "{pins}");
}
