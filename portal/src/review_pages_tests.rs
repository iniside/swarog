//! The merge request lists end to end over the fake issuer, the fake loreserver and the fake gateway: each state tab
//! and filter of the cross-repository list with the `review.list` filters it sends, the tab and filter counts,
//! repository names from the one `lorehub.list` page, a repository's own list and its tab count, the cursor and its Older
//! and Newer links, the Recently merged panel, side reads that fail or outlast their budget, the sidebar's Merge
//! requests section, the retry page when `review.list` is unavailable, a query that names nothing known, the
//! sign-in redirect, the Branches page's Merge request column and buttons (left out past the budget, no "none" past one
//! page), and the New merge request button with its pick of the
//! repositories the user writes to.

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
use crate::browse_pages::{failed, COUNT_BUDGET};
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::browse::BrowseError;
use crate::lore::fake_lore::FakeLore;
use crate::merge_request_pages::tests::{branch_hex, branch_id};
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO: &str = "0123456789abcdef0123456789abcdef";
/// A repository the one `lorehub.list` page does not hold.
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const BOB: &str = "user-bob";

struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    portal: Arc<Portal>,
    cookie: String,
    session: Arc<Session>,
    gateway: FakeGateway,
}

/// A fake loreserver holding repository `REPO`, named `game`, with branch `main` and the merge requests' source
/// branches (the fake answers every repository's listing from these).
fn lore() -> FakeLore {
    let fake = FakeLore::default();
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
    state.branches = ["main", "feature/mine", "feature/done", "feature/other", "feature/ask"]
        .into_iter()
        .map(|name| Branch {
            id: branch_id(name),
            name: name.to_string(),
            latest: Bytes::from_static(&[1; 32]),
            ..Default::default()
        })
        .collect();
    drop(state);
    fake
}

/// The portal signed in as `USER_ID`, over a gateway holding five merge requests: in `REPO` "Mine open" and
/// "Mine merged" by the user and merged by Bob, "Other open" by Bob, and by Bob with the user as reviewer "Review open" in `OTHER`
/// and "Review closed" in `REPO`.
async fn fixture() -> Fixture {
    fixture_over(lore()).await
}

/// [`fixture`] over the fake loreserver `fake`.
async fn fixture_over(fake: FakeLore) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let gateway = FakeGateway::over(&fake);
    {
        let mut state = gateway.state.lock().unwrap();
        let reviews = &mut state.reviews;
        reviews.caller_id = USER_ID.to_string();
        reviews.users = vec![
            (USER_ID.to_string(), HANDLE.to_string()),
            (BOB.to_string(), "Bob#5678".to_string()),
        ];
        reviews.add(
            REPO,
            &branch_hex("feature/mine"),
            &branch_hex("main"),
            "Mine open",
            USER_ID,
            "open",
        );
        let merged = reviews.add(
            REPO,
            &branch_hex("feature/done"),
            &branch_hex("main"),
            "Mine merged",
            USER_ID,
            "merged",
        );
        let merged = reviews
            .merge_requests
            .iter_mut()
            .find(|m| m["id"] == merged["id"])
            .unwrap();
        merged["merged_by_handle"] = json!("Bob#5678");
        reviews.add(
            REPO,
            &branch_hex("feature/other"),
            &branch_hex("main"),
            "Other open",
            BOB,
            "open",
        );
        for (repository, title, state) in [(OTHER, "Review open", "open"), (REPO, "Review closed", "closed")] {
            let added = reviews.add(
                repository,
                &branch_hex("feature/ask"),
                &branch_hex("main"),
                title,
                BOB,
                state,
            );
            let id = added["id"].as_str().unwrap().to_string();
            let reviewer = json!({ "user_id": USER_ID, "handle": HANDLE, "state": "pending" });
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
        _issuer: issuer,
        app,
        portal,
        cookie,
        session,
        gateway,
    }
}

impl Fixture {
    /// The status and body of `path`.
    async fn page(&self, path: &str) -> (StatusCode, String) {
        let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// The `review.list` calls the gateway took.
    fn lists(&self) -> Vec<Call> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.ends_with("/review/merge-requests/list"))
            .collect()
    }

    /// The one `review.list` call that read the page's rows (limit 50).
    fn listed(&self) -> Call {
        let mut rows: Vec<Call> = self.lists().into_iter().filter(|c| c.body["limit"] == 50).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows.remove(0)
    }

    /// The `review.list` calls that read the Recently merged panel (limit 5).
    fn recent(&self) -> Vec<Call> {
        self.lists().into_iter().filter(|c| c.body["limit"] == 5).collect()
    }

    fn forget_calls(&self) {
        self.gateway.state.lock().unwrap().calls.clear();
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
        assert_eq!(
            list.contains(&format!(">{title}</a>")),
            shown.contains(&title),
            "{title}: {page}"
        );
    }
}

#[tokio::test]
async fn each_tab_and_filter_lists_its_merge_requests_and_sends_the_users_id_as_its_filter() {
    let cases = [
        ("open", "review", &["Review open"][..], USER_ID, ""),
        ("closed", "review", &["Review closed"][..], USER_ID, ""),
        ("open", "mine", &["Mine open"][..], "", USER_ID),
        ("merged", "mine", &["Mine merged"][..], "", USER_ID),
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
        let on_tab = format!(
            r#"class="tab on" href="{}""#,
            escaped(&format!("/merge-requests?tab={tab}&who={who}"))
        );
        assert!(page.contains(&on_tab), "{tab} {who}: {page}");
        assert_eq!(page.matches(r#"class="tab on""#).count(), 1, "{page}");
        let on_who = format!(
            r#"<a class="on" href="{}""#,
            escaped(&format!("/merge-requests?tab={tab}&who={who}"))
        );
        assert!(page.contains(&on_who), "{tab} {who}: {page}");
        assert_eq!(page.matches(r#"<a class="on""#).count(), 1, "{page}");
    }
}

#[tokio::test]
async fn the_tabs_count_the_asked_filter_and_each_filter_button_counts_the_asked_tab() {
    let f = fixture().await;
    let (_, page) = f.page("/merge-requests?tab=open&who=mine").await;
    for (tab, count) in [("Open", 1), ("Merged", 1), ("Closed", 0)] {
        assert!(
            page.contains(&format!(r#"{tab} <span class="count">{count}</span>"#)),
            "{tab}: {page}"
        );
    }
    for (button, count) in [("Review requested", 1), ("Mine", 1), ("All open", 3)] {
        assert!(page.contains(&format!("{button} {count}</a>")), "{button}: {page}");
    }
    let (_, page) = f.page("/merge-requests?tab=closed&who=all").await;
    for (tab, count) in [("Open", 3), ("Merged", 1), ("Closed", 1)] {
        assert!(
            page.contains(&format!(r#"{tab} <span class="count">{count}</span>"#)),
            "{tab}: {page}"
        );
    }
    for (button, count) in [("Review requested", 1), ("Mine", 0), ("All closed", 1)] {
        assert!(page.contains(&format!("{button} {count}</a>")), "{button}: {page}");
    }
}

#[tokio::test]
async fn a_cross_row_names_its_repository_from_the_one_list_page_or_shows_unknown_repository() {
    let f = fixture().await;
    let (_, page) = f.page("/merge-requests?tab=open&who=all").await;
    assert!(page.contains(r#"<span class="mono">game</span> · "#), "{page}");
    assert!(
        page.contains(r#"<span class="mono">unknown repository</span> · "#),
        "{page}"
    );
    assert!(
        !page.contains(&format!(r#"<span class="mono">{OTHER}</span> · "#)),
        "a repository past the page never shows its id: {page}"
    );
    assert!(
        !page.contains(&format!(r#"<span class="mono">{REPO}</span> · "#)),
        "{page}"
    );
    let names: Vec<Call> = f
        .gateway
        .calls()
        .into_iter()
        .filter(|c| c.path == "/lorehub/repositories/list")
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert_eq!(names[0].body["limit"], 100, "{names:?}");
    assert!(page.contains("Across the 1 repository you can read"), "{page}");
}

/// The fake loreserver's `BranchList` calls, by the repository (hex) each named.
fn branch_lists(fake: &FakeLore) -> Vec<String> {
    let seen = fake.seen().into_iter().filter(|seen| seen.method == "BranchList");
    seen.map(|seen| crate::pages_history::hex(&seen.partition.unwrap_or_default()))
        .collect()
}

#[tokio::test]
async fn cross_rows_show_branch_names_with_one_listing_read_per_repository() {
    let fake = lore();
    let f = fixture_over(fake.clone()).await;
    let (status, page) = f.page("/merge-requests?tab=open&who=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    for name in ["feature/mine", "feature/other", "feature/ask", "feature/done", "main"] {
        assert!(page.contains(&escaped(name)), "{name}: {page}");
    }
    assert!(
        !page.contains(&branch_hex("main")) && !page.contains(&branch_hex("feature/mine")),
        "{page}"
    );
    let mut lists = branch_lists(&fake);
    lists.sort();
    assert_eq!(
        lists,
        [REPO, OTHER],
        "four rows over two repositories, one listing each"
    );
    assert_eq!(
        branch_reads(&fake),
        0,
        "a full listing names every row without a read by id"
    );
}

/// The fake loreserver's `BranchGet` calls.
fn branch_reads(fake: &FakeLore) -> usize {
    fake.seen()
        .into_iter()
        .filter(|seen| seen.method == "BranchGet")
        .count()
}

/// [`lore`] with its branch listing cut just before `feature/other`: fillers fill the listing to its cap, so
/// `feature/other` streams past it and only a read by id names it.
fn cut_before_other() -> FakeLore {
    let fake = lore();
    {
        let mut state = fake.state.lock().unwrap();
        let other = state
            .branches
            .iter()
            .position(|branch| branch.name == "feature/other")
            .unwrap();
        let other = state.branches.remove(other);
        let fillers = crate::lore::LISTING_CAP - state.branches.len();
        let filler = |i: usize| {
            let name = format!("filler{i:04}");
            Branch {
                id: branch_id(&name),
                name,
                latest: Bytes::from_static(&[1; 32]),
                ..Default::default()
            }
        };
        state.branches.extend((0..fillers).map(filler));
        state.branches.push(other);
    }
    fake
}

#[tokio::test]
async fn a_cross_row_names_a_branch_past_a_cut_listing_with_one_read_by_id() {
    let fake = cut_before_other();
    let f = fixture_over(fake.clone()).await;
    let (status, page) = f.page("/merge-requests?tab=open&who=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(&escaped("feature/other")) && !page.contains("unknown branch"),
        "{page}"
    );
    assert_eq!(branch_reads(&fake), 1, "one read by id, for feature/other only");
}

#[tokio::test]
async fn a_failed_read_past_a_cut_listing_shows_the_placeholder_and_is_not_retried() {
    let fake = cut_before_other();
    fake.state.lock().unwrap().refuse_method = Some(("BranchGet", tonic::Code::Unavailable));
    let f = fixture_over(fake.clone()).await;
    let (status, page) = f.page("/merge-requests?tab=open&who=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains("unknown branch") && !page.contains(&branch_hex("feature/other")),
        "{page}"
    );
    assert_eq!(branch_reads(&fake), 1, "one read, never retried");
}

#[tokio::test]
async fn a_repositorys_rows_name_a_branch_past_a_cut_listing_with_one_read_by_id() {
    let full = lore();
    let f = fixture_over(full.clone()).await;
    let (status, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let opening = branch_reads(&full);
    let fake = cut_before_other();
    let f = fixture_over(fake.clone()).await;
    let (status, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(&escaped("feature/other")) && !page.contains("unknown branch"),
        "{page}"
    );
    assert_eq!(
        branch_reads(&fake),
        opening + 1,
        "the page's own reads plus one by id, for feature/other only"
    );
}

#[tokio::test]
async fn a_branch_no_listing_holds_shows_a_placeholder_not_its_id() {
    let fake = lore();
    fake.state
        .lock()
        .unwrap()
        .branches
        .retain(|branch| branch.name != "feature/other");
    let f = fixture_over(fake).await;
    let (_, page) = f.page("/merge-requests?tab=open&who=all").await;
    assert!(page.contains("unknown branch"), "{page}");
    assert!(!page.contains(&branch_hex("feature/other")), "{page}");
}

#[tokio::test]
async fn a_repositorys_rows_take_their_branch_names_from_the_listing_the_page_opened_with() {
    let fake = lore();
    let f = fixture_over(fake.clone()).await;
    let (status, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(&escaped("feature/mine")) && page.contains(&escaped("feature/other")),
        "{page}"
    );
    assert!(!page.contains(&branch_hex("feature/mine")), "{page}");
    assert_eq!(branch_lists(&fake), [REPO], "the page's own listing only");
}

#[tokio::test]
async fn a_query_naming_no_known_tab_or_filter_is_open_and_review_requested() {
    for query in ["", "?tab=nope&who=zzz", "?tab=open&tab=merged"] {
        let f = fixture().await;
        let (status, page) = f.page(&format!("/merge-requests{query}")).await;
        assert_eq!(status, StatusCode::OK, "{query}: {page}");
        rows(&page, &["Review open"]);
        let listed = f.listed();
        assert_eq!(
            (field(&listed, "state"), field(&listed, "reviewer_id")),
            ("open".to_string(), USER_ID.to_string())
        );
        let on_tab = format!(
            r#"class="tab on" href="{}""#,
            escaped("/merge-requests?tab=open&who=review")
        );
        assert!(page.contains(&on_tab), "{page}");
        assert!(page.contains("Recently merged"), "{query}: {page}");
    }
}

#[tokio::test]
async fn the_drafts_tab_lists_open_drafts_apart_from_open_and_the_repository_tab_counts_both() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        let added = state.reviews.add(
            REPO,
            &branch_hex("feature/draft"),
            &branch_hex("main"),
            "Mine draft",
            USER_ID,
            "open",
        );
        let draft = state
            .reviews
            .merge_requests
            .iter_mut()
            .find(|m| m["id"] == added["id"])
            .unwrap();
        draft["draft"] = json!(1);
    }
    let (status, page) = f.page("/merge-requests?tab=draft&who=mine").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(field(&f.listed(), "state"), "draft");
    rows(&page, &[]);
    assert!(page.contains(">Mine draft</a>"), "{page}");
    let on_tab = format!(
        r#"class="tab on" href="{}""#,
        escaped("/merge-requests?tab=draft&who=mine")
    );
    assert!(page.contains(&on_tab), "{page}");
    assert!(
        page.contains(">All drafts") && page.contains("Showing 1 of 1 drafts."),
        "the drafts tab says drafts: {page}"
    );
    for (tab, count) in [("Open", 1), ("Drafts", 1), ("Merged", 1), ("Closed", 0)] {
        assert!(
            page.contains(&format!(r#"{tab} <span class="count">{count}</span>"#)),
            "{tab}: {page}"
        );
    }

    f.forget_calls();
    let (status, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine open", "Other open"]);
    assert!(
        page.contains(r#"<div class="tbl-foot">2 open in <span class="mono">"#),
        "the other tabs keep the state: {page}"
    );
    assert!(!page.contains(">Mine draft</a>"), "{page}");
    let drafts = format!(
        r#"href="{}">Drafts <span class="count">1</span>"#,
        escaped(&format!("/r/{REPO}/merge-requests?tab=draft"))
    );
    assert!(page.contains(&drafts), "{page}");
    assert!(
        page.contains(r#"Merge requests <span class="count">3</span>"#),
        "{page}"
    );
    let (_, page) = f.page(&format!("/r/{REPO}")).await;
    assert!(
        page.contains(r#"Merge requests <span class="count">3</span></a>"#),
        "{page}"
    );
}

/// The ids of the merge requests titled `titles` in `f`'s gateway.
fn ids(f: &Fixture, titles: &[&str]) -> Vec<String> {
    let state = f.gateway.state.lock().unwrap();
    let id = |title: &&str| {
        state
            .reviews
            .merge_requests
            .iter()
            .find(|m| m["title"] == *title)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    titles.iter().map(id).collect()
}

#[tokio::test]
async fn a_branch_with_an_open_merge_request_or_draft_links_it_and_one_without_offers_a_new_one() {
    let f = fixture().await;
    let [mine, other] = <[String; 2]>::try_from(ids(&f, &["Mine open", "Other open"])).unwrap();
    {
        let mut state = f.gateway.state.lock().unwrap();
        state
            .reviews
            .merge_requests
            .iter_mut()
            .find(|m| m["id"] == other.as_str())
            .unwrap()["draft"] = json!(1);
    }
    let (status, page) = f.page(&format!("/r/{REPO}/branches")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let link = |id: &str| {
        format!(
            r#"<a class="btn sm ghost" href="{}">Open</a>"#,
            escaped(&format!("/r/{REPO}/mr/{id}"))
        )
    };
    assert!(page.contains(&link(&mine)) && page.contains(&link(&other)), "{page}");
    assert_eq!(page.matches(">Open</a>").count(), 2, "{page}");
    // The Merge request column: the number with an open or draft badge, "none" on a branch without one.
    let number = |id: &str| {
        let state = f.gateway.state.lock().unwrap();
        state.reviews.merge_requests.iter().find(|m| m["id"] == id).unwrap()["number"]
            .as_i64()
            .unwrap()
    };
    assert!(page.contains("<th>Merge request</th>"), "{page}");
    let cell = |id: &str, badge: &str| format!(r#"<td><span class="mr-id">!{}</span> {badge}</td>"#, number(id));
    assert!(
        page.contains(&cell(&mine, r#"<span class="badge info">open</span>"#)),
        "{page}"
    );
    assert!(
        page.contains(&cell(&other, r#"<span class="badge plain">draft</span>"#)),
        "{page}"
    );
    let cells = crate::pages_history::tests::merge_cells(&page);
    let (none, dash) = (
        r#"<td><span class="dim">none</span></td>"#,
        r#"<td><span class="dim">—</span></td>"#,
    );
    // feature/done shows its merged request instead; the branch is past the merged head.
    assert_eq!(cells.iter().filter(|cell| *cell == none).count(), 1, "{page}");
    let merged = r#"<span class="badge accent">merged</span><div class="dim small">moved since</div></td>"#;
    assert_eq!(cells.iter().filter(|cell| cell.ends_with(merged)).count(), 1, "{page}");
    assert_eq!(cells[0], dash, "the default branch: {page}");
    // feature/done (merged, moved since) and feature/ask (closed) keep the form.
    assert_eq!(page.matches(&escaped("/mr/new?head=")).count(), 2, "{page}");
    let mut asked: Vec<(String, String, i64)> = f
        .lists()
        .iter()
        .filter(|c| c.body["limit"] == 100)
        .map(|c| {
            (
                field(c, "repository"),
                field(c, "state"),
                c.body["limit"].as_i64().unwrap(),
            )
        })
        .collect();
    asked.sort();
    assert_eq!(
        asked,
        [
            (REPO.to_string(), "draft".to_string(), 100),
            (REPO.to_string(), "open".to_string(), 100)
        ]
    );
}

#[tokio::test]
async fn the_branches_page_offers_a_new_merge_request_on_every_branch_while_review_is_unavailable() {
    let f = fixture().await;
    f.unavailable();
    let (status, page) = f.page(&format!("/r/{REPO}/branches")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page.matches(&escaped("/mr/new?head=")).count(), 4, "{page}");
    assert!(
        !page.contains(">Open</a>") && !page.contains("Merge request</th>") && !page.contains(r#"class="mr-id""#),
        "{page}"
    );
}

#[tokio::test]
async fn the_branches_page_leaves_the_merge_request_column_out_when_review_list_misses_its_budget() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().review_delay = Some(COUNT_BUDGET * 5);
    let started = Instant::now();
    let (status, page) = f.page(&format!("/r/{REPO}/branches")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the page waits for the budget, not the read"
    );
    assert!(
        !page.contains("Merge request</th>") && !page.contains(">none<"),
        "{page}"
    );
    assert_eq!(page.matches(&escaped("/mr/new?head=")).count(), 4, "{page}");
}

#[tokio::test]
async fn a_merge_request_read_past_its_first_page_shows_no_none_it_cannot_know() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        for n in 0..crate::gateway::REVIEW_PAGE {
            state.reviews.add(
                REPO,
                &branch_hex("gone"),
                &branch_hex("main"),
                &format!("Filler {n}"),
                BOB,
                "open",
            );
        }
    }
    let (status, page) = f.page(&format!("/r/{REPO}/branches")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("<th>Merge request</th>"), "{page}");
    assert!(!page.contains(r#"<span class="dim">none</span>"#), "{page}");
}

#[tokio::test]
async fn a_repositorys_list_sends_its_id_and_its_tab_counts_the_open_merge_requests() {
    let f = fixture().await;
    let (status, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine open", "Other open"]);
    let listed = f.listed();
    assert_eq!(
        (field(&listed, "repository"), field(&listed, "state")),
        (REPO.to_string(), "open".to_string())
    );
    assert_eq!(
        (field(&listed, "reviewer_id"), field(&listed, "author_id")),
        (String::new(), String::new())
    );
    assert!(
        page.contains(r#"Merge requests <span class="count">2</span>"#),
        "{page}"
    );
    assert!(!page.contains(r#"<span class="mono">game</span> · "#), "{page}");
    let (_, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=closed")).await;
    rows(&page, &["Review closed"]);
    assert!(
        page.contains(r#"Merge requests <span class="count">2</span>"#),
        "{page}"
    );
}

#[tokio::test]
async fn the_repository_tab_bar_shows_the_open_count_and_no_number_when_the_count_fails() {
    let f = fixture().await;
    let (status, page) = f.page(&format!("/r/{REPO}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"Merge requests <span class="count">2</span></a>"#),
        "{page}"
    );
    f.unavailable();
    let (status, page) = f.page(&format!("/r/{REPO}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let uncounted = format!(
        r#"href="{}/merge-requests">Merge requests</a>"#,
        escaped(&format!("/r/{REPO}"))
    );
    assert!(page.contains(&uncounted), "{page}");
}

/// A third repository, `third`, beside `REPO` in the fake loreserver.
const THIRD: &str = "00112233445566778899aabbccddeeff";

/// The repositories page's "Open merge requests" cells, one per row in the page's order (the cell before Locks).
fn open_cells(page: &str) -> Vec<String> {
    let rows = page.split("<tbody>").nth(1).unwrap().split("</tbody>").next().unwrap();
    rows.split("<tr>")
        .skip(1)
        .map(|row| {
            let cells: Vec<&str> = row.split("<td").collect();
            let cell = cells[cells.len() - 2];
            cell.split_once('>')
                .unwrap()
                .1
                .split("</td>")
                .next()
                .unwrap()
                .replace(r#"<span class="dim">—</span>"#, "—")
        })
        .collect()
}

/// Two repositories, `game` (`REPO`, two open merge requests) and `third` (`THIRD`, none), the latter listed last.
fn two_repositories() -> FakeLore {
    let fake = lore();
    {
        let mut state = fake.state.lock().unwrap();
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&THIRD[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        state.repositories.push(Repository {
            id: Bytes::from(id),
            name: "third".to_string(),
            default_branch_name: "main".to_string(),
            ..Default::default()
        });
    }
    fake
}

/// The repository ids of every `review.openCounts` call the gateway took.
fn counted(f: &Fixture) -> Vec<Vec<String>> {
    f.gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/review/merge-requests/open-counts"))
        .map(|c| {
            c.body["repositories"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap().to_string())
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn the_repositories_list_counts_the_open_merge_requests_in_one_call() {
    let f = fixture_over(two_repositories()).await;
    let (status, page) = f.page("/repositories").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"<th style="text-align: right">Open merge requests</th>"#),
        "{page}"
    );
    // No push anywhere: the rows are by name, game then third.
    assert_eq!(open_cells(&page), ["2", "0"], "{page}");
    assert_eq!(counted(&f), [vec![REPO.to_string(), THIRD.to_string()]]);
    assert!(
        f.lists().iter().all(|c| c.body["limit"] == 1),
        "only the shell's counts: {:?}",
        f.lists()
    );
}

#[tokio::test]
async fn the_count_call_names_only_the_rows_the_filter_keeps() {
    let f = fixture_over(two_repositories()).await;
    let (status, page) = f.page("/repositories?q=thi").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(open_cells(&page), ["0"], "{page}");
    assert_eq!(counted(&f), [vec![THIRD.to_string()]]);
}

#[tokio::test]
async fn a_repository_the_answer_leaves_out_shows_a_dash() {
    let f = fixture_over(two_repositories()).await;
    f.gateway.state.lock().unwrap().reviews.unreadable = vec![THIRD.to_string()];
    let (status, page) = f.page("/repositories").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(open_cells(&page), ["2", "—"], "{page}");
    assert_eq!(counted(&f), [vec![REPO.to_string(), THIRD.to_string()]]);
}

#[tokio::test]
async fn a_failed_count_call_shows_a_dash_for_every_repository() {
    let f = fixture_over(two_repositories()).await;
    f.gateway.state.lock().unwrap().review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (status, page) = f.page("/repositories").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(open_cells(&page), ["—", "—"], "{page}");
    assert_eq!(counted(&f).len(), 1);
}

#[tokio::test]
async fn a_slow_review_service_leaves_every_count_a_dash_within_the_budget() {
    let f = fixture_over(two_repositories()).await;
    let delay = Duration::from_secs(5);
    f.gateway.state.lock().unwrap().review_delay = Some(delay);
    let started = Instant::now();
    let (status, page) = f.page("/repositories").await;
    assert!(
        started.elapsed() < Duration::from_millis(1800),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(open_cells(&page), ["—", "—"], "{page}");
    assert_eq!(counted(&f).len(), 1);
}

/// The part of `page` from its Recently merged panel on.
fn panel(page: &str) -> &str {
    page.split_once("Recently merged").map_or("", |(_, panel)| panel)
}

#[tokio::test]
async fn the_cursor_reaches_review_list_and_the_next_cursor_is_the_older_link() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        for i in 0..50 {
            state.reviews.add(
                REPO,
                &branch_hex("feature/filler"),
                &branch_hex("main"),
                &format!("Filler {i}"),
                BOB,
                "open",
            );
        }
    }
    let (status, page) = f.page("/merge-requests?tab=open&who=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(field(&f.listed(), "cursor"), "");
    let older = format!(
        r#"<a class="btn sm" href="{}">Next</a>"#,
        escaped("/merge-requests?tab=open&who=all&cursor=50")
    );
    assert!(page.contains(&older), "{page}");
    assert!(
        page.contains(r#"<button class="btn sm" type="button" disabled>Previous</button>"#),
        "{page}"
    );
    f.forget_calls();
    let (status, page) = f.page("/merge-requests?tab=open&who=all&cursor=50").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(field(&f.listed(), "cursor"), "50");
    assert!(
        f.lists()
            .iter()
            .filter(|c| c.body["limit"] != 50)
            .all(|c| field(c, "cursor").is_empty()),
        "{:?}",
        f.lists()
    );
    rows(&page, &["Mine open", "Other open", "Review open"]);
    let newer = format!(
        r#"<a class="btn sm" href="{}">Previous</a>"#,
        escaped("/merge-requests?tab=open&who=all")
    );
    assert!(page.contains(&newer), "{page}");
    assert!(
        page.contains(r#"<button class="btn sm" type="button" disabled>Next</button>"#),
        "{page}"
    );
    f.forget_calls();
    let (status, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open&cursor=50")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(field(&f.listed(), "cursor"), "50");
    rows(&page, &["Mine open", "Other open"]);
    assert!(
        page.contains(r#"<div class="tbl-foot">Showing 2 of "#),
        "a later page of a repository's list says how many of all it shows: {page}"
    );
    let newer = format!(
        r#"<a class="btn sm" href="{}">Previous</a>"#,
        escaped(&format!("/r/{REPO}/merge-requests?tab=open"))
    );
    assert!(page.contains(&newer), "{page}");
}

/// The `<select>` named `name` on `page`, none when the page draws none.
fn select<'a>(page: &'a str, name: &str) -> Option<&'a str> {
    let start = page.find(&format!(r#"<select class="select" name="{name}""#))?;
    let end = page[start..].find("</select>").unwrap();
    Some(&page[start..start + end])
}

/// The `review.list` calls that counted (limit 1).
fn counted_lists(f: &Fixture) -> Vec<Call> {
    f.lists().into_iter().filter(|c| c.body["limit"] == 1).collect()
}

/// A count of every repository, author and reviewer: the shell's counts and the filter buttons' each name the user.
fn unfiltered(call: &Call) -> bool {
    ["repository", "author_id", "reviewer_id"]
        .iter()
        .all(|key| field(call, key).is_empty())
}

#[tokio::test]
async fn the_repository_filter_lists_one_repository_by_name_and_the_foot_counts_the_others() {
    let f = fixture().await;
    let (status, page) = f.page(&format!("/merge-requests?tab=open&who=all&repo={REPO}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine open", "Other open"]);
    assert_eq!(field(&f.listed(), "repository"), REPO);
    let repo = select(&page, "repo").expect("the Repository select");
    assert!(
        repo.contains(&format!(r#"<option value="{REPO}" selected>Repository: game</option>"#)),
        "{repo}"
    );
    assert!(repo.contains(r#"<option value="">Repository</option>"#), "{repo}");
    assert!(
        !repo.contains(&format!(">Repository: {REPO}<")),
        "the select shows names, never ids: {repo}"
    );
    assert!(
        page.contains(
            r#"Showing 2 of 3 open in <span class="mono">game</span>. The other 1 is in other repositories."#
        ),
        "{page}"
    );
    let counted = counted_lists(&f);
    assert!(counted.iter().any(unfiltered), "the count past the filter: {counted:?}");
    assert!(
        counted
            .iter()
            .any(|c| field(c, "repository") == REPO && field(c, "author_id") == USER_ID),
        "Mine keeps the filter: {counted:?}"
    );
    let tab = format!(
        r#"href="{}""#,
        escaped(&format!("/merge-requests?tab=merged&who=all&repo={REPO}"))
    );
    assert!(page.contains(&tab), "the tabs keep the filter: {page}");
    let who = format!(
        r#"href="{}""#,
        escaped(&format!("/merge-requests?tab=open&who=mine&repo={REPO}"))
    );
    assert!(page.contains(&who), "the buttons keep the filter: {page}");
    assert!(
        page.contains(r#"<input type="hidden" name="tab" value="open"><input type="hidden" name="who" value="all">"#),
        "{page}"
    );
    f.forget_calls();
    let (_, page) = f.page(&format!("/merge-requests?tab=open&who=all&repo={OTHER}")).await;
    rows(&page, &["Review open"]);
    let repo = select(&page, "repo").unwrap();
    assert!(
        repo.contains(&format!(
            r#"<option value="{OTHER}" selected>Repository: unknown repository</option>"#
        )),
        "{repo}"
    );
    assert!(page.contains(r#"Showing 1 of 3 open in <span class="mono">unknown repository</span>. The other 2 are in other repositories."#), "{page}");
    f.forget_calls();
    let (_, page) = f.page("/merge-requests?tab=open&who=all&repo=not-an-id").await;
    rows(&page, &["Mine open", "Other open", "Review open"]);
    assert_eq!(field(&f.listed(), "repository"), "");
    assert!(
        !counted_lists(&f).iter().any(unfiltered),
        "no count past a filter that is not set: {:?}",
        counted_lists(&f)
    );
    assert!(!page.contains("other repositories"), "{page}");
}

#[tokio::test]
async fn a_failed_or_late_count_past_the_repository_filter_leaves_the_others_out_of_the_foot() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "review backend down".to_string()));
        state.review_status_when = Some(|body| {
            body["limit"] == 1 && body["repository"] == "" && body["author_id"] == "" && body["reviewer_id"] == ""
        });
    }
    let (status, page) = f.page(&format!("/merge-requests?tab=open&who=all&repo={REPO}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"<div class="tbl-foot">2 open in <span class="mono">game</span>.<div class="pager">"#),
        "{page}"
    );
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_delay = Some(COUNT_BUDGET * 5);
        state.review_delay_when = Some(|body| {
            body["limit"] == 1 && body["repository"] == "" && body["author_id"] == "" && body["reviewer_id"] == ""
        });
    }
    let started = Instant::now();
    let (status, page) = f.page(&format!("/merge-requests?tab=open&who=all&repo={REPO}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        started.elapsed() < COUNT_BUDGET * 4,
        "the page waits for the budget, not the count"
    );
    assert!(
        page.contains(r#"<div class="tbl-foot">2 open in <span class="mono">game</span>.<div class="pager">"#),
        "{page}"
    );
}

#[tokio::test]
async fn a_repository_filter_past_one_page_says_how_many_more_the_other_repositories_hold() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        for i in 0..50 {
            state.reviews.add(
                REPO,
                &branch_hex("feature/filler"),
                &branch_hex("main"),
                &format!("Filler {i}"),
                BOB,
                "open",
            );
        }
    }
    // REPO holds 52 open merge requests, OTHER one: the page shows 50 then 2 of the 52, and 1 more is elsewhere.
    let (status, page) = f.page(&format!("/merge-requests?tab=open&who=all&repo={REPO}")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let foot = r#"<div class="tbl-foot">Showing 50 of 52 open in <span class="mono">game</span>. 1 more is in other repositories.<div class="pager">"#;
    assert!(page.contains(foot), "{page}");
    let (status, page) = f
        .page(&format!("/merge-requests?tab=open&who=all&repo={REPO}&cursor=50"))
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let foot = r#"<div class="tbl-foot">Showing 2 of 52 open in <span class="mono">game</span>. 1 more is in other repositories.<div class="pager">"#;
    assert!(page.contains(foot), "{page}");
    assert!(!page.contains("The other"), "{page}");
}

#[tokio::test]
async fn an_author_or_reviewer_id_review_list_refuses_filters_nothing_and_the_list_renders() {
    let f = fixture().await;
    let long = "a".repeat(super::MAX_ID_BYTES + 1);
    for query in [
        format!("author={long}"),
        format!("reviewer={long}"),
        "author=user%00bob".to_string(),
        "reviewer=user%00bob".to_string(),
    ] {
        f.forget_calls();
        let (status, page) = f.page(&format!("/merge-requests?tab=open&who=all&{query}")).await;
        assert_eq!(status, StatusCode::OK, "{query}: {page}");
        let listed = f.listed();
        assert_eq!(
            (field(&listed, "author_id"), field(&listed, "reviewer_id")),
            (String::new(), String::new()),
            "{query}"
        );
        rows(&page, &["Mine open", "Other open", "Review open"]);
        assert!(
            !page.contains(" selected>Author:") && !page.contains(" selected>Reviewer:"),
            "{query}: {page}"
        );
    }
    let at_cap = "a".repeat(super::MAX_ID_BYTES);
    f.forget_calls();
    let (status, _) = f
        .page(&format!("/merge-requests?tab=open&who=all&author={at_cap}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(field(&f.listed(), "author_id"), at_cap, "an id at the cap filters");
}

#[tokio::test]
async fn the_author_and_reviewer_filters_offer_the_caller_and_the_page_authors_and_reach_review_list() {
    let f = fixture().await;
    let (_, page) = f.page(&format!("/merge-requests?tab=open&who=all&author={BOB}")).await;
    rows(&page, &["Other open", "Review open"]);
    assert_eq!(field(&f.listed(), "author_id"), BOB);
    let author = select(&page, "author").expect("the Author select");
    let me = author
        .find(&format!(r#"<option value="{USER_ID}">Author: {HANDLE}</option>"#))
        .expect(author);
    let bob = author
        .find(&format!(r#"<option value="{BOB}" selected>Author: Bob#5678</option>"#))
        .expect(author);
    assert!(me < bob, "the caller comes first: {author}");
    let reviewer = select(&page, "reviewer").expect("the Reviewer select under All");
    assert!(
        reviewer.contains(&format!(r#"<option value="{BOB}">Reviewer: Bob#5678</option>"#)),
        "{reviewer}"
    );
    f.forget_calls();
    let (_, page) = f
        .page(&format!("/merge-requests?tab=open&who=all&reviewer={USER_ID}"))
        .await;
    rows(&page, &["Review open"]);
    assert_eq!(field(&f.listed(), "reviewer_id"), USER_ID);
    assert!(
        select(&page, "reviewer").unwrap().contains(&format!(
            r#"<option value="{USER_ID}" selected>Reviewer: {HANDLE}</option>"#
        )),
        "{page}"
    );
    let (_, page) = f.page("/merge-requests?tab=open&who=all&reviewer=user-gone").await;
    assert!(
        select(&page, "reviewer")
            .unwrap()
            .contains(r#"<option value="user-gone" selected>Reviewer: the chosen user</option>"#),
        "{page}"
    );
    let (_, page) = f.page("/merge-requests?tab=open&who=mine").await;
    assert!(select(&page, "author").is_none(), "Mine fixes the author: {page}");
    assert!(select(&page, "reviewer").is_some(), "{page}");
    f.forget_calls();
    let (_, page) = f
        .page(&format!("/merge-requests?tab=open&who=review&author={BOB}"))
        .await;
    assert!(
        select(&page, "reviewer").is_none(),
        "Review requested fixes the reviewer: {page}"
    );
    let listed = f.listed();
    assert_eq!(
        (field(&listed, "reviewer_id"), field(&listed, "author_id")),
        (USER_ID.to_string(), BOB.to_string())
    );
}

#[tokio::test]
async fn a_repositorys_list_filters_by_author_and_reviewer_but_never_by_another_repository() {
    let f = fixture().await;
    let (status, page) = f
        .page(&format!(
            "/r/{REPO}/merge-requests?tab=closed&reviewer={USER_ID}&repo={OTHER}"
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Review closed"]);
    let listed = f.listed();
    assert_eq!(
        (field(&listed, "repository"), field(&listed, "reviewer_id")),
        (REPO.to_string(), USER_ID.to_string())
    );
    assert!(select(&page, "repo").is_none(), "{page}");
    assert!(
        select(&page, "author").is_some() && select(&page, "reviewer").is_some(),
        "{page}"
    );
    assert!(
        page.contains(r#"<input type="hidden" name="tab" value="closed">"#),
        "{page}"
    );
    assert!(!page.contains(r#"name="who""#), "{page}");
    assert!(
        !page.contains(&format!("repo={OTHER}")),
        "the links carry no repository: {page}"
    );
    let tab = format!(
        r#"href="{}""#,
        escaped(&format!("/r/{REPO}/merge-requests?tab=open&reviewer={USER_ID}"))
    );
    assert!(page.contains(&tab), "{page}");
}

#[tokio::test]
async fn previous_walks_back_through_the_cursor_trail_the_url_carries() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        for i in 0..160 {
            state.reviews.add(
                REPO,
                &branch_hex("feature/filler"),
                &branch_hex("main"),
                &format!("Filler {i}"),
                BOB,
                "open",
            );
        }
    }
    let link = |label: &str, href: &str| format!(r#"<a class="btn sm" href="{}">{label}</a>"#, escaped(href));
    let (_, page) = f.page("/merge-requests?tab=open&who=all&cursor=50").await;
    assert!(
        page.contains(&link("Previous", "/merge-requests?tab=open&who=all")),
        "{page}"
    );
    assert!(
        page.contains(&link("Next", "/merge-requests?tab=open&who=all&cursor=100&trail=50")),
        "{page}"
    );
    f.forget_calls();
    let (_, page) = f.page("/merge-requests?tab=open&who=all&cursor=100&trail=50").await;
    assert_eq!(field(&f.listed(), "cursor"), "100");
    assert!(
        page.contains(&link("Previous", "/merge-requests?tab=open&who=all&cursor=50")),
        "the trail's last page: {page}"
    );
    assert!(
        page.contains(&link(
            "Next",
            "/merge-requests?tab=open&who=all&cursor=150&trail=50%2C100"
        )),
        "{page}"
    );
    let (_, page) = f
        .page(&format!(
            "/r/{REPO}/merge-requests?tab=open&author={BOB}&cursor=100&trail=50"
        ))
        .await;
    assert!(
        page.contains(&link(
            "Previous",
            &format!("/r/{REPO}/merge-requests?tab=open&author={BOB}&cursor=50")
        )),
        "{page}"
    );
    let (_, page) = f.page("/merge-requests?tab=open&who=all&trail=50").await;
    assert!(
        page.contains(r#"<button class="btn sm" type="button" disabled>Previous</button>"#),
        "a trail without a cursor is the first page: {page}"
    );
    assert!(
        page.contains(&link("Next", "/merge-requests?tab=open&who=all&cursor=50")),
        "{page}"
    );
}

#[test]
fn a_trail_carries_cursors_holding_commas_and_percent_signs() {
    let trail = vec!["a,b".to_string(), "50%2C".to_string(), String::new(), "c".to_string()];
    assert_eq!(super::trail_of(&super::trail_text(&trail)), trail);
    assert!(super::trail_of("").is_empty());
}

#[tokio::test]
async fn recently_merged_reads_the_merged_state_of_the_asked_filter_on_the_open_tab_only() {
    let f = fixture().await;
    let (_, page) = f.page("/merge-requests?tab=open&who=mine").await;
    let recent = f.recent();
    assert_eq!(recent.len(), 1, "{recent:?}");
    assert_eq!(
        (field(&recent[0], "state"), field(&recent[0], "author_id")),
        ("merged".to_string(), USER_ID.to_string())
    );
    assert_eq!(
        (field(&recent[0], "reviewer_id"), field(&recent[0], "repository")),
        (String::new(), String::new())
    );
    let merged = panel(&page);
    assert!(merged.contains("<th>Source revision</th>"), "{page}");
    assert!(merged.contains(">Mine merged</a>"), "{page}");
    let number = f
        .gateway
        .state
        .lock()
        .unwrap()
        .reviews
        .merge_requests
        .iter()
        .find(|m| m["title"] == "Mine merged")
        .unwrap()["number"]
        .as_i64()
        .unwrap();
    assert!(
        merged.contains(&format!(r#"<span class="mono">!{number}</span> · "#)),
        "Mine merged's !{number}: {page}"
    );
    assert!(merged.contains("Bob#5678</span>"), "{page}");
    let revision = "a".repeat(64);
    let link = format!(
        r#"<a class="mono" href="{}">rev:{revision}</a>"#,
        escaped(&format!("/r/{REPO}/rev/{revision}"))
    );
    assert!(merged.contains(&link), "{page}");
    f.forget_calls();
    let (_, page) = f.page("/merge-requests?tab=open&who=review").await;
    let recent = f.recent();
    assert_eq!(recent.len(), 1, "{recent:?}");
    assert_eq!(
        (field(&recent[0], "state"), field(&recent[0], "reviewer_id")),
        ("merged".to_string(), USER_ID.to_string())
    );
    assert!(panel(&page).contains("No merged merge requests"), "{page}");
    f.forget_calls();
    let (_, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open")).await;
    let recent = f.recent();
    assert_eq!(recent.len(), 1, "{recent:?}");
    assert_eq!(
        (field(&recent[0], "state"), field(&recent[0], "repository")),
        ("merged".to_string(), REPO.to_string())
    );
    assert!(panel(&page).contains(">Mine merged</a>"), "{page}");
    for path in [
        "/merge-requests?tab=merged&who=mine".to_string(),
        format!("/r/{REPO}/merge-requests?tab=closed"),
    ] {
        f.forget_calls();
        let (status, page) = f.page(&path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {page}");
        assert!(!page.contains("Recently merged"), "{path}: {page}");
        assert!(f.recent().is_empty(), "{path}: {:?}", f.recent());
    }
}

#[tokio::test]
async fn failed_side_reads_leave_the_filters_uncounted_and_the_panel_out_while_the_list_renders() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "review backend down".to_string()));
        state.review_status_when = Some(|body| body["limit"] != 50);
    }
    let (status, page) = f.page("/merge-requests?tab=open&who=mine").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine open"]);
    assert!(page.contains("Mine 1</a>"), "{page}");
    assert!(page.contains(">Review requested</a>"), "{page}");
    assert!(page.contains(">All open</a>"), "{page}");
    assert!(!page.contains("Recently merged"), "{page}");
    assert!(!f.recent().is_empty());
    let (status, page) = f.page(&format!("/r/{REPO}/merge-requests?tab=open")).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    rows(&page, &["Mine open", "Other open"]);
    assert!(!page.contains("Recently merged"), "{page}");
}

#[tokio::test]
async fn a_slow_count_leaves_the_repository_tab_uncounted_within_its_budget() {
    let f = fixture().await;
    let delay = Duration::from_secs(5);
    f.gateway.state.lock().unwrap().review_delay = Some(delay);
    let started = Instant::now();
    let (status, page) = f.page(&format!("/r/{REPO}")).await;
    assert!(started.elapsed() < delay, "{:?}", started.elapsed());
    assert_eq!(status, StatusCode::OK, "{page}");
    let uncounted = format!(
        r#"href="{}/merge-requests">Merge requests</a>"#,
        escaped(&format!("/r/{REPO}"))
    );
    assert!(page.contains(&uncounted), "{page}");
}

#[tokio::test]
async fn the_sidebar_links_review_requested_and_mine_the_asked_one_active_only_when_signed_in() {
    let f = fixture().await;
    let review = r#"href="/merge-requests?tab=open&amp;who=review">"#;
    let mine = r#"href="/merge-requests?tab=open&amp;who=mine">"#;
    for (path, active) in [
        ("/merge-requests?tab=open&who=review".to_string(), Some(review)),
        ("/merge-requests?tab=merged&who=mine".to_string(), Some(mine)),
        ("/merge-requests?tab=open&who=all".to_string(), None),
        (format!("/r/{REPO}"), None),
    ] {
        let (status, page) = f.page(&path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {page}");
        assert!(
            page.contains(r#"<div class="nav-title">Merge requests</div>"#),
            "{path}: {page}"
        );
        for link in [review, mine] {
            let class = if Some(link) == active {
                "nav-item active"
            } else {
                "nav-item"
            };
            assert!(
                page.contains(&format!(r#"class="{class}" {link}"#)),
                "{path} {link}: {page}"
            );
        }
    }
    for session in [Some(&f.session), None] {
        let response = failed(&f.portal, session.map(|s| &**s), &BrowseError::NotFound).await;
        let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        let page = String::from_utf8(body.to_vec()).unwrap();
        assert_eq!(page.contains("Review requested"), session.is_some(), "{page}");
        assert_eq!(page.contains(mine), session.is_some(), "{page}");
    }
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
        (
            "/merge-requests?tab=merged".to_string(),
            "%2Fmerge-requests%3Ftab%3Dmerged".to_string(),
        ),
        (
            format!("/r/{REPO}/merge-requests"),
            format!("%2Fr%2F{REPO}%2Fmerge-requests"),
        ),
        ("/merge-requests/new".to_string(), "%2Fmerge-requests%2Fnew".to_string()),
    ] {
        let response = f
            .app
            .clone()
            .oneshot(Request::get(&path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        let location = response.headers().get(header::LOCATION).unwrap().to_str().unwrap();
        assert_eq!(location, format!("/login?next={next}"), "{path}");
    }
    assert!(f.lists().is_empty());
}

#[tokio::test]
async fn the_cross_repository_list_offers_a_new_merge_request() {
    let f = fixture().await;
    let (status, page) = f.page("/merge-requests").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let head = &page[page.find(r#"<div class="page-head">"#).unwrap()..page.find(r#"<div class="panel">"#).unwrap()];
    assert!(
        head.contains(r#"<a class="btn primary" href="/merge-requests/new">New merge request</a>"#),
        "{head}"
    );
}

#[tokio::test]
async fn the_pick_lists_only_the_repositories_the_user_writes_to_each_linking_its_form() {
    let f = fixture_over(two_repositories()).await;
    f.gateway
        .state
        .lock()
        .unwrap()
        .actions_on
        .insert(REPO.to_string(), vec!["read".to_string(), "write".to_string()]);
    let (status, page) = f.page("/merge-requests/new").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(
            r#"<a href="/merge-requests">Merge requests</a><span class="sep">/</span><span class="cur">New</span>"#
        ),
        "{page}"
    );
    assert!(page.contains("<h1>New merge request</h1>"), "{page}");
    let link = format!(
        r#"<a class="repo-name" href="{}">game</a>"#,
        escaped(&format!("/r/{REPO}/mr/new"))
    );
    assert!(page.contains(&link), "{page}");
    assert!(
        !page.contains(">third</a>") && !page.contains(THIRD),
        "a read-only repository is not offered: {page}"
    );
    assert!(
        !page.contains("No repository to merge in") && !page.contains("Only the first"),
        "{page}"
    );
}

#[tokio::test]
async fn a_pick_with_no_repository_to_write_to_says_so() {
    let f = fixture_over(two_repositories()).await;
    let (status, page) = f.page("/merge-requests/new").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.contains(r#"<div class="state-title">No repository to merge in</div>"#),
        "{page}"
    );
    assert!(!page.contains("<table"), "{page}");
}

#[tokio::test]
async fn a_cut_listing_says_the_pick_stops_at_the_cap() {
    let fake = lore();
    {
        let mut state = fake.state.lock().unwrap();
        let first = state.repositories[0].clone();
        for i in 0..crate::lore::LISTING_CAP {
            let mut id = [0xaa_u8; 16];
            id[..8].copy_from_slice(&(i as u64).to_be_bytes());
            state.repositories.push(Repository {
                id: Bytes::copy_from_slice(&id),
                name: format!("filler-{i}"),
                ..first.clone()
            });
        }
    }
    let f = fixture_over(fake).await;
    f.gateway.state.lock().unwrap().actions = Some(vec!["read".to_string(), "write".to_string()]);
    let (status, page) = f.page("/merge-requests/new").await;
    assert_eq!(status, StatusCode::OK, "{page:.300}");
    assert!(
        page.contains(&format!(
            "Only the first {} repositories were read",
            crate::lore::LISTING_CAP
        )),
        "{page:.2000}"
    );
}

#[tokio::test]
async fn a_failed_listing_is_the_retry_page() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().list_status = Some((StatusCode::SERVICE_UNAVAILABLE, "lore down".to_string()));
    let (status, page) = f.page("/merge-requests/new").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{page}");
    assert!(!page.contains("lore down") && !page.contains("<table"), "{page}");
}

#[tokio::test]
async fn a_filter_count_that_fails_leaves_its_tab_uncounted_and_marks_the_list_partial() {
    let f = fixture().await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "review backend down".to_string()));
        // The All open count alone: the shell's counts name the user as reviewer or author.
        state.review_status_when =
            Some(|body| body["limit"] == 1 && body["author_id"] == "" && body["reviewer_id"] == "");
    }
    let (status, page) = f.page("/merge-requests?tab=open&who=mine").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(">All open</a>"), "{page}");
    assert!(
        page.contains(crate::browse_pages::tests::STALE),
        "an uncounted filter is partial: {page}"
    );
}

#[tokio::test]
async fn recently_merged_that_cannot_be_read_leaves_the_panel_out_and_marks_the_list_partial() {
    let f = fixture().await;
    let (status, page) = f.page("/merge-requests?tab=open&who=mine").await;
    assert!(
        status == StatusCode::OK && !page.contains(crate::browse_pages::tests::STALE),
        "whole when read: {page}"
    );
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "review backend down".to_string()));
        state.review_status_when = Some(|body| body["state"] == "merged");
    }
    let (status, page) = f.page("/merge-requests?tab=open&who=mine").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(!page.contains("Recently merged"), "{page}");
    assert!(
        page.contains(crate::browse_pages::tests::STALE),
        "a left-out panel is partial: {page}"
    );
}

#[tokio::test]
async fn a_row_in_a_repository_past_the_first_page_of_names_shows_its_name_read_by_id() {
    let fake = lore();
    {
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&OTHER[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let tools = Repository {
            id: Bytes::from(id),
            name: "tools".to_string(),
            default_branch_name: "main".to_string(),
            ..Default::default()
        };
        fake.state.lock().unwrap().repositories.push(tools);
    }
    let f = fixture_over(fake).await;
    f.gateway.state.lock().unwrap().page = 1;
    let (status, page) = f.page("/merge-requests?tab=open&who=all").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Review open") && page.contains("tools"), "{page}");
    assert!(!page.contains(crate::repository_names::UNKNOWN_REPOSITORY), "{page}");
    assert!(!page.contains(crate::browse_pages::tests::STALE), "{page}");
}
