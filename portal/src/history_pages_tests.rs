//! The page deadline of [`gather`]: past it the page keeps what was read and drops the rest; the history
//! pager over the route, Newer walking back one page at a time through the trail the URL carries; and the branches
//! page over the route: the `?q=` filter, the All, Mine, Active and Stale segments with their counts, a head not read
//! leaving the Active and Stale counts out, and the pager with its "Showing N of M" foot.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::{Branch, BranchPoint, RevisionIdentifier};
use lore_wire::lore::thin_client::v1::Revision;
use lore_wire::urc::model::Revision as ListedRevision;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::browse_pages::tests::{lore, portal, portal_over, sig, REPO, STALE};
use crate::config;
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::pages_history::hex;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

use super::*;

/// Sets its flag when dropped: the read holding it was abandoned.
struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Answers `n` at once, or never while it holds `stall`.
async fn answer(n: u32, stall: Option<Dropped>) -> u32 {
    if let Some(_held) = stall {
        std::future::pending::<()>().await;
    }
    n
}

#[tokio::test(start_paused = true)]
async fn the_page_deadline_keeps_what_was_read_and_drops_a_read_that_never_answers() {
    let dropped = Arc::new(AtomicBool::new(false));
    let reads = vec![
        answer(1, None),
        answer(2, Some(Dropped(dropped.clone()))),
        answer(3, None),
    ];
    let deadline = tokio::time::Instant::now() + READS_TIME;
    // Without the deadline the stalled read would hold the page forever: this bound fails the test instead.
    let gathered = tokio::time::timeout(READS_TIME * 4, gather(reads, deadline)).await;
    assert_eq!(gathered.expect("gather must give up at its deadline"), (vec![1], true));
    assert!(
        dropped.load(Ordering::SeqCst),
        "the stalled read must be dropped, not left running"
    );
    assert!(tokio::time::Instant::now() >= deadline);
}

#[tokio::test(start_paused = true)]
async fn reads_that_all_answer_are_kept_in_order_and_not_late() {
    let reads = (1..=READS_AT_ONCE as u32 + 2).map(|n| answer(n, None)).collect();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    assert_eq!(
        gather(reads, deadline).await,
        ((1..=READS_AT_ONCE as u32 + 2).collect(), false)
    );
}

// ---------------------------------------------------------------- the pager over the route

/// `lore` whose `main` holds r1..r70, r70 its head: three history pages of 30, 30 and 10.
fn long_main() -> FakeLore {
    let fake = lore(Vec::new());
    let mut state = fake.state.lock().unwrap();
    let main_id = state.branches[0].id.clone();
    state.branches[0].latest = sig("r70");
    for number in 1..=70u64 {
        let name = format!("r{number}");
        let parent = (number > 1).then(|| sig(&format!("r{}", number - 1)));
        let listed = ListedRevision {
            id: sig(&name),
            commit_message: format!("commit {name}"),
            parent_self: parent,
            number,
            ..Default::default()
        };
        state.graph.insert(sig(&name).to_vec(), listed);
        let revision = Revision {
            signature: sig(&name),
            identifier: Some(RevisionIdentifier {
                branch_id: main_id.clone(),
                number,
            }),
            commit_message: format!("commit {name}"),
            number,
            ..Default::default()
        };
        state.revisions.insert(sig(&name).to_vec(), revision);
    }
    drop(state);
    fake
}

/// The href of the pager button `label`, `None` when it is drawn disabled.
fn pager(body: &str, label: &str) -> Option<String> {
    let body = body.replace("&#x2f;", "/").replace("&amp;", "&");
    let end = body.find(&format!("\">{label}</a>"))?;
    let start = body[..end].rfind("href=\"")? + "href=\"".len();
    Some(body[start..end].to_string())
}

#[tokio::test]
async fn newer_walks_back_one_page_at_a_time_through_the_trail_the_url_carries() {
    let issuer = FakeIssuer::start().await;
    let fake = long_main();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let shows = |body: &str, newest: u64, oldest: u64| {
        body.contains(&format!("commit r{newest}<"))
            && body.contains(&format!("commit r{oldest}<"))
            && !body.contains(&format!("commit r{}<", newest + 1))
            && (oldest == 1 || !body.contains(&format!("commit r{}<", oldest - 1)))
    };

    let (status, first) = get_page(&app, &format!("{r}/history"), &session).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert!(shows(&first, 70, 41), "{first}");
    assert_eq!(pager(&first, "Newer"), None, "{first}");
    let second_href = pager(&first, "Older").expect("an Older link");
    assert_eq!(second_href, format!("{r}/history?older={}", hex(&sig("r40"))));

    let (status, second) = get_page(&app, &second_href, &session).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert!(shows(&second, 40, 11), "{second}");
    assert_eq!(
        pager(&second, "Newer").as_deref(),
        Some(format!("{r}/history").as_str()),
        "{second}"
    );
    let third_href = pager(&second, "Older").expect("an Older link");
    assert_eq!(
        third_href,
        format!("{r}/history?older={}&trail={}", hex(&sig("r10")), hex(&sig("r40")))
    );

    let (status, third) = get_page(&app, &third_href, &session).await;
    assert_eq!(status, StatusCode::OK, "{third}");
    assert!(shows(&third, 10, 1), "{third}");
    assert_eq!(pager(&third, "Older"), None, "the last page: {third}");
    let back = pager(&third, "Newer").expect("a Newer link");
    assert_eq!(back, second_href, "Newer goes back one page, not to the first: {third}");
    let (status, again) = get_page(&app, &back, &session).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert!(shows(&again, 40, 11), "{again}");
}

#[tokio::test]
async fn a_trail_that_is_not_hex_is_not_found_and_a_trail_without_older_is_the_first_page() {
    let issuer = FakeIssuer::start().await;
    let fake = long_main();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let (status, body) = get_page(
        &app,
        &format!("{r}/history?older={}&trail=zz", hex(&sig("r10"))),
        &session,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        fake.state.lock().unwrap().histories.is_empty(),
        "no revision list is read"
    );

    let (status, body) = get_page(&app, &format!("{r}/history?trail={}", hex(&sig("r40"))), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("commit r70<") && body.contains("head of main"), "{body}");
    assert_eq!(pager(&body, "Newer"), None, "{body}");
    let older = pager(&body, "Older").expect("an Older link");
    assert_eq!(
        older,
        format!("{r}/history?older={}", hex(&sig("r40"))),
        "the ignored trail is not carried on: {body}"
    );
}

// ---------------------------------------------------------------- the branches page over the route

const DAY: u64 = 86_400_000;

/// `lore` whose branches are `main` (its head an hour old) and `branches`: each a name, its creator and the age in
/// days of its head, none for a branch nothing was pushed to. A head of age `u64::MAX` names a revision lore lacks.
fn with_branches(branches: &[(&str, &str, Option<u64>)]) -> FakeLore {
    let fake = lore(Vec::new());
    let now = crate::browse_pages::now_ms();
    let mut state = fake.state.lock().unwrap();
    let add = |state: &mut crate::lore::fake_lore::State, name: &str, creator: &str, age: Option<u64>| {
        let id = Bytes::from(format!("{name}-id").into_bytes());
        let latest = match age {
            None => Bytes::from_static(&[0; 32]),
            Some(u64::MAX) => sig(&format!("missing-{name}")),
            Some(days) => {
                let head = sig(&format!("head-{name}"));
                let revision = Revision {
                    signature: head.clone(),
                    identifier: Some(RevisionIdentifier {
                        branch_id: id.clone(),
                        number: 1,
                    }),
                    commit_message: format!("commit {name}"),
                    number: 1,
                    timestamp: now - days * DAY - 3_600_000,
                    ..Default::default()
                };
                state.revisions.insert(head.to_vec(), revision);
                head
            }
        };
        Branch {
            id,
            name: name.to_string(),
            creator: creator.to_string(),
            latest,
            ..Default::default()
        }
    };
    let main = add(&mut state, "main", "", Some(0));
    let mut all = vec![Branch {
        id: state.branches[0].id.clone(),
        ..main
    }];
    for (name, creator, age) in branches {
        all.push(add(&mut state, name, creator, *age));
    }
    state.branches = all;
    drop(state);
    fake
}

/// The branch names of the rows of `body`, in order.
fn branch_rows(body: &str) -> Vec<String> {
    let marker = r#"<span class="ref" style="color: var(--text); font-size: 12.5px">"#;
    body.split(marker)
        .skip(1)
        .map(|rest| rest[..rest.find('<').unwrap()].replace("&#x2f;", "/"))
        .collect()
}

/// The segment links of `body`: (label with its count, href, on).
fn segments(body: &str) -> Vec<(String, String, bool)> {
    let body = body.replace("&#x2f;", "/").replace("&amp;", "&");
    let seg = &body[body.find(r#"<div class="seg">"#).expect("the segments")..];
    let seg = &seg[..seg.find("</div>").unwrap()];
    seg.split("<a")
        .skip(1)
        .map(|link| {
            let on = link.starts_with(r#" class="on""#);
            let href = link.split("href=\"").nth(1).unwrap();
            let (href, rest) = href.split_once('"').unwrap();
            (rest[1..rest.find("</a>").unwrap()].to_string(), href.to_string(), on)
        })
        .collect()
}

/// The four branches besides `main` the segment tests read: two of the user's, one active and one stale, and two of
/// others', one stale and one nothing was pushed to.
fn segmented() -> FakeLore {
    with_branches(&[
        ("feature/fog", USER_ID, Some(1)),
        ("feature/rain", "someone-else", Some(40)),
        ("spike/old", USER_ID, Some(60)),
        ("fresh", "someone-else", None),
    ])
}

#[tokio::test]
async fn the_segments_count_all_mine_active_and_stale_and_each_keeps_its_rows() {
    let issuer = FakeIssuer::start().await;
    let fake = segmented();
    let (app, session) = portal(&issuer, &fake).await;
    let base = format!("/r/{REPO}/branches");
    let (status, body) = get_page(&app, &base, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let expected = |on: &str| {
        [
            ("All 5", base.clone()),
            ("Mine 2", format!("{base}?show=mine")),
            ("Active 2", format!("{base}?show=active")),
            ("Stale 2", format!("{base}?show=stale")),
        ]
        .map(|(label, href)| (label.to_string(), href, label.starts_with(on)))
        .to_vec()
    };
    assert_eq!(segments(&body), expected("All"), "{body}");
    assert!(!body.contains(STALE), "every read made it: {body}");
    assert_eq!(
        branch_rows(&body),
        ["main", "feature/fog", "feature/rain", "spike/old", "fresh"],
        "{body}"
    );
    assert!(body.contains("Showing 5 of 5 branches."), "{body}");
    let heads = fake.seen().iter().filter(|seen| seen.method == "RevisionInfo").count();
    assert_eq!(
        heads, 4,
        "one head read for each pushed branch, the page's rows and the counts together"
    );

    for (show, label, rows) in [
        ("mine", "Mine", &["feature/fog", "spike/old"][..]),
        ("active", "Active", &["main", "feature/fog"][..]),
        ("stale", "Stale", &["feature/rain", "spike/old"][..]),
    ] {
        let (status, body) = get_page(&app, &format!("{base}?show={show}"), &session).await;
        assert_eq!(status, StatusCode::OK, "{show}: {body}");
        assert_eq!(branch_rows(&body), rows, "{show}: {body}");
        assert_eq!(segments(&body), expected(label), "{show}: {body}");
        assert!(body.contains("Showing 2 of 2 branches."), "{show}: {body}");
        assert!(
            body.contains(&format!(r#"<input type="hidden" name="show" value="{show}">"#)),
            "{show}: {body}"
        );
    }
    let (_, body) = get_page(&app, &format!("{base}?show=nonsense"), &session).await;
    assert_eq!(branch_rows(&body).len(), 5, "an unknown segment is All: {body}");
    assert!(!body.contains(r#"name="show""#), "{body}");
}

#[tokio::test]
async fn the_filter_keeps_the_branches_whose_name_holds_it_and_the_segments_count_and_carry_it() {
    let issuer = FakeIssuer::start().await;
    let fake = segmented();
    let (app, session) = portal(&issuer, &fake).await;
    let base = format!("/r/{REPO}/branches");
    let (status, body) = get_page(&app, &format!("{base}?q=%20FEATURE%20"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        branch_rows(&body),
        ["feature/fog", "feature/rain"],
        "the filter ignores case and the spaces around it: {body}"
    );
    let labels: Vec<_> = segments(&body)
        .into_iter()
        .map(|(label, href, _)| (label, href))
        .collect();
    let q = "q=+FEATURE+";
    assert_eq!(
        labels,
        [
            ("All 2".to_string(), format!("{base}?{q}")),
            ("Mine 1".to_string(), format!("{base}?{q}&show=mine")),
            ("Active 1".to_string(), format!("{base}?{q}&show=active")),
            ("Stale 1".to_string(), format!("{base}?{q}&show=stale")),
        ],
        "{body}"
    );
    assert!(
        body.contains(r#"name="q" value=" FEATURE ""#) && body.contains("Filter branches"),
        "{body}"
    );
    assert!(body.contains("Showing 2 of 2 branches."), "{body}");

    let (_, body) = get_page(&app, &format!("{base}?q=feature&show=stale"), &session).await;
    assert_eq!(branch_rows(&body), ["feature/rain"], "{body}");
    let (_, body) = get_page(&app, &format!("{base}?q=nothing-like-it"), &session).await;
    assert!(
        branch_rows(&body).is_empty() && body.contains("No branches.") && body.contains("Showing 0 of 0 branches."),
        "{body}"
    );
    // A repeated `q` does not parse: the page lists every branch.
    let (status, body) = get_page(&app, &format!("{base}?q=a&q=b"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(branch_rows(&body).len(), 5, "{body}");
}

#[tokio::test]
async fn a_head_not_read_leaves_the_active_and_stale_counts_out_and_a_stale_list_names_what_it_left_out() {
    let issuer = FakeIssuer::start().await;
    let fake = with_branches(&[
        ("feature/fog", USER_ID, Some(1)),
        ("spike/old", USER_ID, Some(60)),
        ("lost", "x", Some(u64::MAX)),
    ]);
    let (app, session) = portal(&issuer, &fake).await;
    let base = format!("/r/{REPO}/branches");
    let (status, body) = get_page(&app, &base, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let labels: Vec<_> = segments(&body).into_iter().map(|(label, _, _)| label).collect();
    assert_eq!(
        labels,
        ["All 4", "Mine 2", "Active", "Stale"],
        "never a wrong count: {body}"
    );
    assert!(!body.contains("left out of this list"), "{body}");
    let (_, body) = get_page(&app, &format!("{base}?show=stale"), &session).await;
    assert_eq!(branch_rows(&body), ["spike/old"], "{body}");
    assert!(
        body.contains("1 branch is left out of this list: its head was not read."),
        "{body}"
    );
    assert!(
        body.contains("Showing 1 of 1+ branches."),
        "a list that left branches out may hold more: {body}"
    );
    let (_, body) = get_page(&app, &format!("{base}?show=active"), &session).await;
    assert_eq!(branch_rows(&body), ["main", "feature/fog"], "{body}");
    assert!(body.contains("Showing 2 of 2+ branches."), "{body}");
}

#[tokio::test]
async fn a_failed_merge_request_read_leaves_the_column_out_and_shows_the_stale_banner_and_none_when_read() {
    let issuer = FakeIssuer::start().await;
    let fake = segmented();
    let gateway = FakeGateway::over(&fake);
    let (app, session) = portal_over(&issuer, &fake, &gateway).await;
    let base = format!("/r/{REPO}/branches");
    let (status, body) = get_page(&app, &base, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(STALE), "every read made it: {body}");
    {
        let mut state = gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        // The column's draft page; the shell's counts read open ones only.
        state.review_status_when = Some(|body| body["state"] == "draft");
    }
    let (status, body) = get_page(&app, &base, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Active 2"), "the counts were read: {body}");
    assert!(body.contains(STALE), "a column left out is partial: {body}");
}

/// Forks `fake`'s branch `name` from `main` at the revision `at`, so the page reads its movement.
fn fork(fake: &FakeLore, name: &str, at: Bytes) {
    let mut state = fake.state.lock().unwrap();
    let main = state.branches[0].id.clone();
    let branch = state.branches.iter_mut().find(|branch| branch.name == name).unwrap();
    branch.stack = vec![BranchPoint {
        branch_id: main,
        revision_signature: at,
    }];
}

#[tokio::test]
async fn a_failed_movement_read_leaves_the_row_without_it_and_shows_the_stale_banner() {
    let issuer = FakeIssuer::start().await;
    let fake = with_branches(&[("feature/fog", USER_ID, Some(1))]);
    let (app, session) = portal(&issuer, &fake).await;
    let base = format!("/r/{REPO}/branches");
    let (status, body) = get_page(&app, &base, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains(STALE),
        "a branch that did not fork from main has no movement to read: {body}"
    );
    // Neither walk of the movement is in the fake's graph, so its read fails.
    fork(&fake, "feature/fog", sig("nowhere"));
    let (status, body) = get_page(&app, &base, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(branch_rows(&body), ["main", "feature/fog"], "{body}");
    assert!(body.contains("Active 2"), "the heads were read: {body}");
    assert!(body.contains(STALE), "a movement left out is partial: {body}");
}

#[tokio::test]
async fn a_movement_read_past_the_page_deadline_keeps_the_pages_notice_and_shows_the_stale_banner() {
    let issuer = FakeIssuer::start().await;
    // Each read answers within the request bound, but READS_AT_ONCE at a time, three rounds run past READS_TIME.
    let names: Vec<String> = (0..READS_AT_ONCE * 3).map(|n| format!("b{n:02}")).collect();
    let branches: Vec<(&str, &str, Option<u64>)> = names.iter().map(|name| (name.as_str(), "x", Some(1))).collect();
    let fake = with_branches(&branches);
    let main_latest = fake.state.lock().unwrap().branches[0].latest.clone();
    for name in &names {
        // Forked at main's head: the behind walk is empty, the ahead walk the branch's head alone.
        fork(&fake, name, main_latest.clone());
        let head = sig(&format!("head-{name}"));
        fake.state.lock().unwrap().graph.insert(
            head.to_vec(),
            ListedRevision {
                id: head,
                number: 1,
                ..Default::default()
            },
        );
    }
    // The behind walk starts at main's head.
    fake.state.lock().unwrap().late_history = Some((main_latest.to_vec(), READS_TIME * 2 / 5));
    let (app, session) = portal(&issuer, &fake).await;
    // Active reads every head first, so only the movement misses the deadline.
    let (status, body) = get_page(&app, &format!("/r/{REPO}/branches?show=active"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!("Active {}", names.len() + 1)),
        "the heads were read: {body}"
    );
    assert!(
        body.contains("did not answer in time"),
        "the page's own notice stays: {body}"
    );
    assert!(body.contains(STALE), "a movement left out is partial: {body}");
}

#[tokio::test]
async fn a_failed_head_read_of_a_row_past_the_head_scan_cap_shows_the_stale_banner() {
    let issuer = FakeIssuer::start().await;
    let names: Vec<String> = (0..HEAD_SCAN_CAP).map(|n| format!("b{n:03}")).collect();
    let mut branches: Vec<(&str, &str, Option<u64>)> = names.iter().map(|name| (name.as_str(), "x", None)).collect();
    branches[0].2 = Some(u64::MAX);
    let fake = with_branches(&branches);
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = get_page(&app, &format!("/r/{REPO}/branches"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(branch_rows(&body).contains(&"b000".to_string()), "{body}");
    // Past the cap no count needs the head, so only the row's own read marks the page.
    assert!(body.contains(STALE), "a row without its head is partial: {body}");
}

#[tokio::test]
async fn a_slow_head_of_a_branch_off_the_page_leaves_the_counts_out_within_the_count_budget() {
    let issuer = FakeIssuer::start().await;
    let names: Vec<String> = (0..BRANCH_PAGE).map(|n| format!("b{n:03}")).collect();
    let mut branches: Vec<(&str, &str, Option<u64>)> = names.iter().map(|name| (name.as_str(), "x", None)).collect();
    branches.push(("slow", "x", Some(1)));
    let fake = with_branches(&branches);
    fake.state
        .lock()
        .unwrap()
        .late_revisions
        .insert(sig("head-slow").to_vec(), READS_TIME * 4);
    let (app, session) = portal(&issuer, &fake).await;
    let started = std::time::Instant::now();
    let (status, body) = get_page(&app, &format!("/r/{REPO}/branches"), &session).await;
    let took = started.elapsed();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        took < READS_TIME / 2,
        "the counts wait COUNT_BUDGET, not the page's deadline: {took:?}"
    );
    assert_eq!(branch_rows(&body).len(), BRANCH_PAGE, "{body}");
    assert!(!branch_rows(&body).contains(&"slow".to_string()), "{body}");
    let labels: Vec<_> = segments(&body).into_iter().map(|(label, _, _)| label).collect();
    assert_eq!(
        labels,
        [
            format!("All {}", BRANCH_PAGE + 2),
            "Mine 0".to_string(),
            "Active".to_string(),
            "Stale".to_string()
        ],
        "{body}"
    );
    assert!(
        !body.contains("did not answer in time"),
        "the page's own rows were read: {body}"
    );
    assert!(body.contains(STALE), "counts left out are partial: {body}");
}

/// The head reads `fake` took.
fn head_reads(fake: &FakeLore) -> usize {
    fake.seen().iter().filter(|seen| seen.method == "RevisionInfo").count()
}

#[tokio::test]
async fn a_list_longer_than_the_head_scan_cap_offers_no_active_or_stale_and_reads_only_its_rows_heads() {
    let issuer = FakeIssuer::start().await;
    let base = format!("/r/{REPO}/branches");
    // At the cap (main and 199 branches nothing was pushed to) the segments are offered with their counts.
    let names: Vec<String> = (0..HEAD_SCAN_CAP - 1).map(|n| format!("b{n:03}")).collect();
    let fresh: Vec<(&str, &str, Option<u64>)> = names.iter().map(|name| (name.as_str(), "x", None)).collect();
    let fake = with_branches(&fresh);
    let (app, session) = portal(&issuer, &fake).await;
    let (_, body) = get_page(&app, &format!("{base}?show=active"), &session).await;
    let labels: Vec<_> = segments(&body).into_iter().map(|(label, _, on)| (label, on)).collect();
    let expected = [
        (format!("All {HEAD_SCAN_CAP}"), false),
        ("Mine 0".to_string(), false),
        ("Active 1".to_string(), true),
        ("Stale 0".to_string(), false),
    ];
    assert_eq!(labels, expected, "{body}");
    assert_eq!(branch_rows(&body), ["main"], "{body}");

    // One past it (main and 200 pushed branches): no Active or Stale, no head read past the rows' own.
    let names: Vec<String> = (0..HEAD_SCAN_CAP).map(|n| format!("b{n:03}")).collect();
    let pushed: Vec<(&str, &str, Option<u64>)> = names.iter().map(|name| (name.as_str(), "x", Some(1))).collect();
    let fake = with_branches(&pushed);
    let (app, session) = portal(&issuer, &fake).await;
    let before = head_reads(&fake);
    let (status, body) = get_page(&app, &base, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        head_reads(&fake) - before,
        BRANCH_PAGE,
        "only the page's rows read their heads"
    );
    assert!(!body.contains(STALE), "every row's head was read: {body}");
    let all = format!("All {}", HEAD_SCAN_CAP + 1);
    let expected = vec![
        (all.clone(), base.clone(), true),
        ("Mine 0".to_string(), format!("{base}?show=mine"), false),
    ];
    assert_eq!(segments(&body), expected, "{body}");
    assert_eq!(branch_rows(&body).len(), BRANCH_PAGE, "{body}");
    for show in ["active", "stale"] {
        let (status, body) = get_page(&app, &format!("{base}?show={show}"), &session).await;
        assert_eq!(status, StatusCode::OK, "{show}: {body}");
        assert_eq!(segments(&body), expected, "{show} falls back to All: {body}");
        assert_eq!(branch_rows(&body).len(), BRANCH_PAGE, "{show}: {body}");
        assert!(!body.contains(r#"name="show""#), "{show}: {body}");
        assert!(
            body.contains(&format!("Showing {BRANCH_PAGE} of {} branches.", HEAD_SCAN_CAP + 1)),
            "{show}: {body}"
        );
    }
    // The filter brings the list under the cap: the segments are offered again.
    let (_, body) = get_page(&app, &format!("{base}?q=b0"), &session).await;
    let labels: Vec<_> = segments(&body).into_iter().map(|(label, _, _)| label).collect();
    assert_eq!(labels.len(), 4, "{body}");
    assert!(
        labels[2].starts_with("Active") && labels[3].starts_with("Stale"),
        "{body}"
    );
}

#[tokio::test]
async fn mine_matches_the_creator_ignoring_ascii_case() {
    let issuer = FakeIssuer::start().await;
    let upper = USER_ID.to_ascii_uppercase();
    assert_ne!(upper, USER_ID);
    let fake = with_branches(&[
        ("feature/fog", upper.as_str(), Some(1)),
        ("other", "someone-else", None),
    ]);
    let (app, session) = portal(&issuer, &fake).await;
    let base = format!("/r/{REPO}/branches");
    let (_, body) = get_page(&app, &base, &session).await;
    let labels: Vec<_> = segments(&body).into_iter().map(|(label, _, _)| label).collect();
    assert_eq!(labels[1], "Mine 1", "{body}");
    let (_, body) = get_page(&app, &format!("{base}?show=mine"), &session).await;
    assert_eq!(branch_rows(&body), ["feature/fog"], "{body}");
}

#[tokio::test]
async fn the_pager_shows_a_page_of_branches_at_a_time_and_says_how_many_of_how_many() {
    let issuer = FakeIssuer::start().await;
    let names: Vec<String> = (0..120).map(|n| format!("b{n:03}")).collect();
    let branches: Vec<(&str, &str, Option<u64>)> = names.iter().map(|name| (name.as_str(), "x", None)).collect();
    let fake = with_branches(&branches);
    let (app, session) = portal(&issuer, &fake).await;
    let base = format!("/r/{REPO}/branches");

    let (status, first) = get_page(&app, &base, &session).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(branch_rows(&first).len(), BRANCH_PAGE, "{first}");
    assert_eq!(branch_rows(&first)[1], "b000", "{first}");
    assert!(
        first.contains(&format!("Showing {BRANCH_PAGE} of 121 branches.")),
        "{first}"
    );
    assert_eq!(pager(&first, "Previous"), None, "{first}");
    assert!(
        first.contains(r#"<button class="btn sm" type="button" disabled>Previous</button>"#),
        "{first}"
    );
    assert_eq!(
        pager(&first, "Next").as_deref(),
        Some(format!("{base}?from={BRANCH_PAGE}").as_str()),
        "{first}"
    );

    let (_, last) = get_page(&app, &format!("{base}?from={}", 2 * BRANCH_PAGE), &session).await;
    assert_eq!(branch_rows(&last).len(), 121 - 2 * BRANCH_PAGE, "{last}");
    assert_eq!(branch_rows(&last)[0], format!("b{:03}", 2 * BRANCH_PAGE - 1), "{last}");
    assert!(
        last.contains(&format!("Showing {} of 121 branches.", 121 - 2 * BRANCH_PAGE)),
        "{last}"
    );
    assert_eq!(pager(&last, "Next"), None, "{last}");
    assert_eq!(
        pager(&last, "Previous").as_deref(),
        Some(format!("{base}?from={BRANCH_PAGE}").as_str()),
        "{last}"
    );

    // A place past the end lists nothing and links back.
    let (status, past) = get_page(&app, &format!("{base}?from={}", usize::MAX), &session).await;
    assert_eq!(status, StatusCode::OK, "{past}");
    assert!(
        branch_rows(&past).is_empty() && pager(&past, "Next").is_none() && pager(&past, "Previous").is_some(),
        "{past}"
    );

    // The filter and the segment ride along the pager.
    let (_, filtered) = get_page(&app, &format!("{base}?q=b&show=mine"), &session).await;
    assert!(branch_rows(&filtered).is_empty(), "no branch is the user's: {filtered}");
    let (_, filtered) = get_page(&app, &format!("{base}?q=b&from={BRANCH_PAGE}"), &session).await;
    assert_eq!(branch_rows(&filtered)[0], format!("b{BRANCH_PAGE:03}"), "{filtered}");
    assert_eq!(
        pager(&filtered, "Previous").as_deref(),
        Some(format!("{base}?q=b").as_str()),
        "{filtered}"
    );
    assert_eq!(
        pager(&filtered, "Next").as_deref(),
        Some(format!("{base}?q=b&from={}", 2 * BRANCH_PAGE).as_str()),
        "{filtered}"
    );
}

fn full_sig(n: u8) -> Bytes {
    Bytes::from(vec![n; 32])
}

fn merge_history_lore() -> (FakeLore, String) {
    let fake = lore(Vec::new());
    let mut state = fake.state.lock().unwrap();
    state.public = state.repositories.clone();
    let main_id = hex(&state.branches[0].id);
    let branch_id = state.branches[0].id.clone();
    state.branches[0].latest = full_sig(3);
    let specs = [
        (3u8, 3u64, Some(2u8), Some(9u8), "Merge !1"),
        (2u8, 2u64, Some(1u8), Some(8u8), "Unmatched merge"),
        (1u8, 1u64, None, None, "Initial"),
    ];
    for (n, number, parent_self, parent_other, msg) in specs {
        let sig = full_sig(n);
        let listed = ListedRevision {
            id: sig.clone(),
            commit_message: msg.to_string(),
            parent_self: parent_self.map(full_sig),
            parent_other: parent_other.map(full_sig),
            number,
            ..Default::default()
        };
        state.graph.insert(sig.to_vec(), listed);
        let revision = Revision {
            signature: sig,
            identifier: Some(RevisionIdentifier {
                branch_id: branch_id.clone(),
                number,
            }),
            commit_message: msg.to_string(),
            number,
            parent_self: parent_self.map(|p| lore_wire::lore::thin_client::v1::revision::Parent {
                signature: full_sig(p),
                identifier: None,
            }),
            parent_other: parent_other.map(|p| lore_wire::lore::thin_client::v1::revision::Parent {
                signature: full_sig(p),
                identifier: None,
            }),
            ..Default::default()
        };
        state.revisions.insert(full_sig(n).to_vec(), revision);
    }
    drop(state);
    (fake, main_id)
}

async fn get_page(app: &Router, path: &str, session: &str) -> (StatusCode, String) {
    let mut request = Request::get(path);
    if !session.is_empty() {
        request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={session}"));
    }
    let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

async fn portal_over_public(issuer: &FakeIssuer, fake: &FakeLore, gateway: &FakeGateway) -> (Router, String) {
    issuer.set_public(&[REPO]);
    {
        let mut state = fake.state.lock().unwrap();
        state.public = state.repositories.clone();
    }
    let addr = fake.serve(None).await;
    let gateway = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gateway}"));
    vars.insert(config::PUBLIC_CLIENT_ID, PUBLIC_CLIENT_ID.to_string());
    vars.insert(config::PUBLIC_CLIENT_SECRET, PUBLIC_CLIENT_SECRET.to_string());
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires,
    };
    let id = random_token();
    portal.sessions.insert(
        id.clone(),
        Session::new(USER_ID.to_string(), HANDLE.to_string(), login),
        expires,
        now,
    );
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    (app, id)
}

#[tokio::test]
async fn history_and_revision_link_matched_merge_requests_skip_anonymous_and_mark_stale_on_error() {
    let issuer = FakeIssuer::start().await;
    let (fake, _) = merge_history_lore();
    let gateway = FakeGateway::over(&fake);
    let main_hex = hex(&fake.state.lock().unwrap().branches[0].id);
    let padded_main = if main_hex.len() < 32 {
        format!("{:0<32}", main_hex)
    } else {
        main_hex
    };
    let mr_id = {
        let state = gateway.state.lock().unwrap();
        let main_branch_id = Bytes::from(
            (0..16)
                .map(|i| u8::from_str_radix(&padded_main[i * 2..i * 2 + 2], 16).unwrap())
                .collect::<Vec<_>>(),
        );
        drop(state);
        fake.state.lock().unwrap().branches[0].id = main_branch_id;
        let mut state = gateway.state.lock().unwrap();
        let src = "b".repeat(32);
        let mut mr = state
            .reviews
            .add(REPO, &src, &padded_main, "Add fog", USER_ID, "merged");
        mr["merge_revision"] = serde_json::json!(hex(&full_sig(3)));
        *state.reviews.merge_requests.last_mut().unwrap() = mr.clone();
        mr["id"].as_str().unwrap().to_string()
    };
    let (app, session) = portal_over_public(&issuer, &fake, &gateway).await;
    let r = format!("/r/{REPO}");

    let (status, body) = get_page(&app, &format!("{r}/history"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(STALE), "{body}");
    let mr_link = format!(r#"<a class="mr-id" href="&#x2f;r&#x2f;{REPO}&#x2f;mr&#x2f;{mr_id}">!1</a>"#);
    assert!(body.contains(&mr_link), "{body}");
    assert_eq!(
        body.matches("· merge").count(),
        1,
        "unmatched merge row keeps fallback: {body}"
    );

    let (status, body) = get_page(&app, &format!("{r}/rev/{}", hex(&full_sig(3))), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(STALE), "{body}");
    assert!(
        body.contains(&format!(
            r#"<span>merge of {mr_link} into <span class="ref">main</span></span>"#
        )),
        "{body}"
    );
    assert!(!body.contains(&padded_main), "branch name shown, never id: {body}");

    let (status, body) = get_page(&app, &format!("{r}/rev/{}", hex(&full_sig(2))), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(STALE), "unmatched merge revision is an answer: {body}");
    assert!(body.contains("<span>merge</span>"), "{body}");

    let calls_before = gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/merge-revisions"))
        .count();
    let (status, anon_history) = get_page(&app, &format!("{r}/history"), "").await;
    assert_eq!(status, StatusCode::OK, "{anon_history}");
    assert_eq!(anon_history.matches("· merge").count(), 2, "{anon_history}");
    let (status, anon_rev) = get_page(&app, &format!("{r}/rev/{}", hex(&full_sig(3))), "").await;
    assert_eq!(status, StatusCode::OK, "{anon_rev}");
    assert!(anon_rev.contains("<span>merge</span>"), "{anon_rev}");
    let calls_after = gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/merge-revisions"))
        .count();
    assert_eq!(calls_after, calls_before, "anonymous visitors skip by_merge_revisions");

    {
        let mut state = gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.review_status_when = Some(|body| body.get("revisions").is_some());
    }
    let (status, stale_history) = get_page(&app, &format!("{r}/history"), &session).await;
    assert_eq!(status, StatusCode::OK, "{stale_history}");
    assert!(
        stale_history.contains(STALE),
        "failed by_merge_revisions marks history stale: {stale_history}"
    );
    assert_eq!(stale_history.matches("· merge").count(), 2, "{stale_history}");
    let (status, stale_rev) = get_page(&app, &format!("{r}/rev/{}", hex(&full_sig(3))), &session).await;
    assert_eq!(status, StatusCode::OK, "{stale_rev}");
    assert!(
        stale_rev.contains(STALE),
        "failed by_merge_revisions marks revision stale: {stale_rev}"
    );
    assert!(stale_rev.contains("<span>merge</span>"), "{stale_rev}");
}
