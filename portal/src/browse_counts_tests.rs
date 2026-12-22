//! The repository header's badges and the shell's counts on the browse pages, their budget and the stale banner.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::Router;
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{NodeType, RevisionTreeResponse, TreeNode};

use super::tests::{lore, node, page, portal, retry_button, signed_in_over, REPO, STALE};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::SCAN_BOUND;
use crate::merge_request_pages::tests::branch_hex;

/// A root level of `a.bin` (2 KB) and the folder `Content` (3 MB).
fn sized() -> Vec<RevisionTreeResponse> {
    let sized = |path: &str, node_type: NodeType, size: u64| {
        let node = TreeNode {
            path: path.to_string(),
            node_type: node_type as i32,
            size,
            ..Default::default()
        };
        RevisionTreeResponse {
            payload: Some(Payload::Node(node)),
        }
    };
    vec![
        sized("a.bin", NodeType::File, 2048),
        sized("Content", NodeType::Directory, 3 * 1024 * 1024),
    ]
}

#[tokio::test]
async fn a_writer_sees_the_write_badge_the_lock_count_and_the_branch_size_and_no_read_only_chip() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(sized());
    let gateway = FakeGateway::over(&fake);
    {
        let mut state = gateway.state.lock().unwrap();
        state.actions = Some(vec!["read".to_string(), "write".to_string()]);
        state.row.insert("locks".to_string(), serde_json::json!(14));
    }
    let (app, cookie, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    let (status, body) = page(&app, &format!("/r/{REPO}"), &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<span class="mono">game</span><span class="badge accent">write</span>"#),
        "{body}"
    );
    assert!(
        body.contains(r#"<dt>Your access</dt><dd><span class="badge accent">write</span></dd>"#),
        "{body}"
    );
    assert!(body.contains(r#"Locks <span class="count">14</span></a>"#), "{body}");
    assert!(body.contains("<dt>Size on main</dt><dd>3.0 MB</dd>"), "{body}");
    assert!(!body.contains("ro-chip"), "{body}");
}

#[tokio::test]
async fn a_reader_sees_the_read_badge_and_the_read_only_chip_and_no_bridge_leaves_the_locks_tab_uncounted() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(sized());
    let (app, cookie) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}"), &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<span class="mono">game</span><span class="badge plain">read</span>"#),
        "{body}"
    );
    assert!(body.contains(r#"<span class="ro-chip">Read only</span>"#), "{body}");
    assert!(body.contains(">Locks</a>"), "{body}");
}

/// The portal signed in as `USER_ID` over repository `REPO`, whose gateway holds `asked` open merge requests by Bob
/// asking the user's review, `mine` open ones by the user and `held` locks the user holds.
async fn counted(asked: usize, mine: usize, held: usize) -> (FakeIssuer, Router, String, FakeGateway) {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("a.txt", 0)]);
    let gateway = FakeGateway::over(&fake);
    {
        let mut state = gateway.state.lock().unwrap();
        state.locks = (0..held)
            .map(|i| serde_json::json!({ "repository": REPO, "repository_name": "game", "branch": "main", "path": format!("f{i}"), "owner_id": USER_ID, "owner_handle": HANDLE, "locked_at": null }))
            .collect();
        let reviews = &mut state.reviews;
        reviews.caller_id = USER_ID.to_string();
        let (main, side) = (branch_hex("main"), branch_hex("side"));
        for _ in 0..asked {
            let added = reviews.add(REPO, &side, &main, "Asked", "user-bob", "open");
            let reviewer = serde_json::json!({ "user_id": USER_ID, "handle": HANDLE, "state": "requested" });
            reviews
                .reviewers
                .insert(added["id"].as_str().unwrap().to_string(), vec![reviewer]);
        }
        for _ in 0..mine {
            reviews.add(REPO, &side, &main, "Mine", USER_ID, "open");
        }
    }
    let (app, cookie, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    (issuer, app, cookie, gateway)
}

/// The sidebar's Review requested, Mine and My locks badges of `body`, none for a badge not drawn.
fn badges(body: &str) -> [Option<String>; 3] {
    ["</svg>Review requested", "</svg>Mine", "</svg>My locks"].map(|label| {
        let after = body.split_once(label)?.1;
        let item = after.split_once("</a>")?.0;
        let count = item.strip_prefix("<span class=\"count")?.split_once('>')?.1;
        Some(count.trim_end_matches("</span>").to_string())
    })
}

#[tokio::test]
async fn the_repositories_list_is_at_repositories_and_home_is_at_the_root() {
    let (_issuer, app, cookie, _gateway) = counted(0, 0, 0).await;
    let (status, body) = page(&app, "/repositories", &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("<h1>Repositories</h1>") && body.contains(">game</a>"),
        "{body}"
    );
    assert!(
        body.contains(r#"<a class="nav-item active" href="/repositories">"#),
        "{body}"
    );
    assert!(
        body.contains(r#"<a class="nav-item" href="/">"#) && body.contains("</svg>Home</a>"),
        "{body}"
    );
    assert!(body.contains(r#"action="/repositories" role="search""#), "{body}");
    let (status, body) = page(&app, "/", &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Home</h1>"), "{body}");
    // A repository's crumbs lead back to the list.
    let (_, body) = page(&app, &format!("/r/{REPO}"), &cookie).await;
    assert!(
        body.contains(r#"<a href="/repositories">Repositories</a><span class="sep">/</span>"#),
        "{body}"
    );
}

#[tokio::test]
async fn every_signed_in_page_shows_the_review_mine_and_lock_counts() {
    let (_issuer, app, cookie, gateway) = counted(2, 3, 4).await;
    for path in [
        "/repositories".to_string(),
        format!("/r/{REPO}"),
        "/notifications".to_string(),
        "/locks".to_string(),
    ] {
        let (status, body) = page(&app, &path, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(
            badges(&body),
            [Some("2".into()), Some("3".into()), Some("4".into())],
            "{path}"
        );
        assert!(
            body.contains(r#"Review requested<span class="count alert">2</span>"#),
            "{path}: {body}"
        );
        assert!(
            body.contains(r#"My locks<span class="count warn">4</span>"#),
            "{path}: {body}"
        );
    }
    let counts: Vec<_> = gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/review/merge-requests/list") && c.body["limit"] == 1)
        .collect();
    assert!(counts.iter().all(|c| c.body["state"] == "open"), "{counts:?}");
    assert!(
        counts.iter().any(|c| c.body["reviewer_id"] == USER_ID)
            && counts.iter().any(|c| c.body["author_id"] == USER_ID),
        "{counts:?}"
    );
}

#[tokio::test]
async fn a_count_past_100_shows_100_plus_and_100_shows_100() {
    let (_issuer, app, cookie, _gateway) = counted(101, 100, 101).await;
    let (status, body) = page(&app, "/repositories", &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        badges(&body),
        [Some("100+".into()), Some("100".into()), Some("100+".into())]
    );
}

#[tokio::test]
async fn a_hundred_locks_on_the_last_page_show_100() {
    let (_issuer, app, cookie, _gateway) = counted(0, 0, 100).await;
    let (_, body) = page(&app, "/repositories", &cookie).await;
    assert_eq!(badges(&body), [None, None, Some("100".into())]);
}

#[tokio::test]
async fn a_count_that_misses_the_budget_is_not_shown_and_the_page_waits_for_it_beside_its_own_calls() {
    let (_issuer, app, cookie, gateway) = counted(2, 3, 4).await;
    gateway.state.lock().unwrap().review_delay = Some(Duration::from_secs(5));
    let started = Instant::now();
    let (status, body) = page(&app, "/repositories", &cookie).await;
    // The list's own open counts and the shell's counts each wait out one budget, together.
    assert!(
        started.elapsed() < Duration::from_millis(1800),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(badges(&body), [None, None, Some("4".into())]);
    {
        let mut state = gateway.state.lock().unwrap();
        state.review_delay = None;
        state.my_locks_delay = Some(Duration::from_secs(5));
    }
    let (_, body) = page(&app, "/repositories", &cookie).await;
    assert_eq!(badges(&body), [Some("2".into()), Some("3".into()), None]);
}

#[tokio::test]
async fn a_shell_count_that_misses_the_budget_or_fails_shows_the_stale_banner_and_none_when_all_are_read() {
    let (_issuer, app, cookie, gateway) = counted(2, 3, 4).await;
    let (_, body) = page(&app, "/repositories", &cookie).await;
    assert!(
        !body.contains(STALE) && !body.contains(r#"class="banner warn""#),
        "every count was read: {body}"
    );
    gateway.state.lock().unwrap().my_locks_delay = Some(Duration::from_secs(5));
    let (status, body) = page(&app, "/repositories", &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<div class="banner warn">"#) && body.contains(STALE),
        "{body}"
    );
    assert!(body.contains(&retry_button("/repositories")), "{body}");
    {
        let mut state = gateway.state.lock().unwrap();
        state.my_locks_delay = None;
        state.locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    }
    let (_, body) = page(&app, "/locks", &cookie).await;
    assert!(
        body.contains(STALE) && body.contains(&retry_button("/locks")),
        "a failed count is partial too: {body}"
    );
    gateway.state.lock().unwrap().locks_status = None;
    let (_, body) = page(&app, "/repositories", &cookie).await;
    assert!(
        !body.contains(STALE),
        "the flag is the request's, not the portal's: {body}"
    );
}

/// Whether a read's body is the one to fail.
type When = fn(&serde_json::Value) -> bool;

#[tokio::test]
async fn a_missed_open_count_merge_request_tab_count_or_bell_read_shows_the_stale_banner_and_none_when_read() {
    let (_issuer, app, cookie, gateway) = counted(1, 1, 0).await;
    let repository = format!("/r/{REPO}");
    for path in ["/repositories", repository.as_str()] {
        let (status, body) = page(&app, path, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert!(!body.contains(STALE), "every read made it: {path}: {body}");
    }
    let down = || Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let fails: [(&str, When); 2] = [
        // review.openCounts, the repositories list's column: the only review read with no limit.
        ("/repositories", |body| body["limit"].is_null()),
        // The repository's Merge requests tab: one row of its open ones; the shell's counts name no repository.
        (repository.as_str(), |body| {
            body["limit"] == 1 && body["repository"] != ""
        }),
    ];
    for (path, when) in fails {
        {
            let mut state = gateway.state.lock().unwrap();
            state.review_status = down();
            state.review_status_when = Some(when);
        }
        let (status, body) = page(&app, path, &cookie).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(
            badges(&body),
            [Some("1".into()), Some("1".into()), None],
            "the shell's counts were read: {path}"
        );
        assert!(
            body.contains(STALE) && body.contains(&retry_button(path)),
            "a count left out is partial: {path}: {body}"
        );
    }
    {
        let mut state = gateway.state.lock().unwrap();
        state.review_status = None;
        state.inbox_list_status = down();
    }
    let (status, body) = page(&app, "/repositories", &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(STALE), "a bell left unread is partial: {body}");
}

#[tokio::test]
async fn an_error_page_over_a_missed_shell_count_shows_its_own_retry_and_no_stale_banner() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("a.txt", 0)]);
    let gateway = FakeGateway::over(&fake);
    let (app, cookie, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    gateway.state.lock().unwrap().my_locks_delay = Some(Duration::from_secs(5));
    fake.state.lock().unwrap().refuse = Some(tonic::Code::Unavailable);
    let (status, body) = page(&app, &format!("/r/{REPO}"), &cookie).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("Lore is not answering"), "{body}");
    assert_eq!(badges(&body)[2], None, "the My locks count missed its budget: {body}");
    assert!(
        !body.contains(STALE) && !body.contains(r#"class="banner warn""#),
        "the state page carries its own Retry: {body}"
    );
    assert_eq!(body.matches(">Retry</button>").count(), 1, "{body}");
    assert!(
        body.contains(&retry_button(&format!("/r/{REPO}"))),
        "the state page's Retry is a GET form: {body}"
    );
}

#[tokio::test]
async fn a_failed_count_call_hides_only_its_count() {
    let (_issuer, app, cookie, gateway) = counted(2, 3, 4).await;
    {
        let mut state = gateway.state.lock().unwrap();
        state.review_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
        state.review_status_when = Some(|body| body["reviewer_id"] != "");
    }
    let (status, body) = page(&app, "/repositories", &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(badges(&body), [None, Some("3".into()), Some("4".into())]);
    {
        let mut state = gateway.state.lock().unwrap();
        state.review_status = None;
        state.locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    }
    let (status, body) = page(&app, "/repositories", &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(badges(&body), [Some("2".into()), Some("3".into()), None]);
}
