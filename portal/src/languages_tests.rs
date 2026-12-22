//! The languages bar: what is counted and how it is shared out, and the bounds of a scan, over the fake loreserver.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::Router;
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{NodeType, RevisionTreeResponse, TreeNode};
use tokio::sync::Semaphore;
use tonic::Code;

use super::{Languages, Limits, Tally, Walk};
use crate::browse_pages::tests::{lore, page, sig, tuned, REPO, STALE};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::FakeIssuer;
use crate::lore::fake_lore::FakeLore;
use crate::lore::{LoreError, RepositoryId};

fn entry(path: &str, size: u64, node_type: NodeType, link: u32) -> TreeNode {
    TreeNode {
        path: path.to_string(),
        size,
        node_type: node_type as i32,
        link_repository_index: link,
        ..Default::default()
    }
}

fn file(path: &str, size: u64) -> TreeNode {
    entry(path, size, NodeType::File, 0)
}

fn shares(nodes: &[TreeNode]) -> Vec<(String, String)> {
    let mut tally = Tally::default();
    nodes.iter().for_each(|node| tally.add(node));
    let bar = tally.bar();
    bar.map(|bar| bar.shares.into_iter().map(|s| (s.name, s.percent)).collect())
        .unwrap_or_default()
}

fn named(shares: &[(&str, &str)]) -> Vec<(String, String)> {
    shares
        .iter()
        .map(|&(name, percent)| (name.to_string(), percent.to_string()))
        .collect()
}

#[test]
fn the_six_largest_are_named_the_rest_is_other_and_the_shares_add_up() {
    let nodes = [
        file("a.cpp", 700),
        file("b.CS", 600),
        file("c.py", 500),
        file("d.hlsl", 400),
        file("e.c", 300),
        file("f.lua", 200),
        file("g.go", 100),
        file("h.rs", 100),
    ];
    let expected = named(&[
        ("C++", "24.1"),
        ("C#", "20.7"),
        ("Python", "17.2"),
        ("HLSL", "13.8"),
        ("C", "10.4"),
        ("Lua", "6.9"),
        ("Other", "6.9"),
    ]);
    assert_eq!(shares(&nodes), expected);
    let thirds = [file("a.rs", 1), file("b.go", 1), file("c.py", 1)];
    let expected = named(&[("Go", "33.4"), ("Python", "33.3"), ("Rust", "33.3")]);
    assert_eq!(shares(&thirds), expected);
}

#[test]
fn only_own_files_of_a_known_name_are_counted() {
    let long = format!("{}/{}.RS", "d/".repeat(2000), "n".repeat(100_000));
    let nodes = [
        file(&long, 1),
        file("docker/dockerfile", 1),
        file("MAKEFILE", 1),
        // Unknown, without an extension, a bare extension, a folder's extension and a trailing dot.
        file("big.bin", 1000),
        file("LICENSE", 1000),
        file(".rs", 1000),
        file("src.rs/notes", 1000),
        file("odd.", 1000),
        file(&format!("x.{}", "e".repeat(100_000)), 1000),
        // A folder's size is its files'; links and what lies under them are another repository's.
        entry("lib.py", 1000, NodeType::Directory, 0),
        entry("vendor.py", 1000, NodeType::Link, 1),
        entry("vendor.py/a.py", 1000, NodeType::File, 1),
    ];
    let expected = named(&[("Dockerfile", "33.4"), ("Makefile", "33.3"), ("Rust", "33.3")]);
    assert_eq!(shares(&nodes), expected);
    assert!(shares(&[file("big.bin", 1000), file("empty.rs", 0)]).is_empty());
    assert_eq!(
        shares(&[file("a.rs", u64::MAX), file("b.rs", u64::MAX)]),
        named(&[("Rust", "100.0")])
    );
}

fn streamed(node: TreeNode) -> RevisionTreeResponse {
    RevisionTreeResponse {
        payload: Some(Payload::Node(node)),
    }
}

/// A repository whose whole tree is 3 bytes of Rust and 1 of Go.
fn repository() -> FakeLore {
    let fake = lore(Vec::new());
    fake.state.lock().unwrap().whole = vec![streamed(file("src/main.rs", 3)), streamed(file("tool.go", 1))];
    fake
}

/// The portal over `fake` with `limits`, and its session.
async fn portal(issuer: &FakeIssuer, fake: &FakeLore, limits: Limits) -> (Router, String) {
    let tune = |portal: &mut crate::Portal| portal.languages.limits = limits;
    let (app, session, _) = tuned(issuer, fake, &FakeGateway::over(fake), tune).await;
    (app, session)
}

/// What `awaited` gives, failing the test when it does not within 30 s: a scan no test can finish would otherwise
/// hang the run, which holds the machine's rollout lock. Under paused time it fails at once.
async fn limited<T>(awaited: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), awaited)
        .await
        .expect("the test hung")
}

/// Limits under which a page waits for its scan however loaded the machine is.
fn patient() -> Limits {
    Limits {
        wait: Duration::from_secs(60),
        ..Limits::default()
    }
}

/// Whether the root page draws the bar; the page is whole and not marked stale either way.
async fn drawn(app: &Router, session: &str) -> bool {
    drawn_at(app, session, "").await
}

/// [`drawn`] of the root page with `query`.
async fn drawn_at(app: &Router, session: &str, query: &str) -> bool {
    let (status, body) = limited(page(app, &format!("/r/{REPO}{query}"), session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(STALE), "{body}");
    let bar = body.contains(r#"aria-label="Languages: Rust 75.0%, Go 25.0%""#);
    assert_eq!(bar, body.contains(">Languages<"), "{body}");
    bar
}

fn scans(fake: &FakeLore) -> usize {
    fake.state.lock().unwrap().scans.len()
}

#[tokio::test]
async fn ten_requests_share_one_scan_the_next_reads_the_cache_and_a_new_revision_scans_again() {
    let (issuer, fake) = (FakeIssuer::start().await, repository());
    fake.state.lock().unwrap().late_whole = Some(Duration::from_millis(100));
    let (app, session) = portal(&issuer, &fake, patient()).await;

    let views = (0..10).map(|_| drawn(&app, &session));
    assert_eq!(futures::future::join_all(views).await, [true; 10]);
    assert_eq!(scans(&fake), 1);
    let asked = fake.state.lock().unwrap().scans[0].clone();
    assert!(asked.path_prefix.is_none() && !asked.include_last_revision, "{asked:?}");

    assert!(drawn(&app, &session).await);
    assert_eq!(scans(&fake), 1, "the second view reads the cache");

    {
        let mut state = fake.state.lock().unwrap();
        let tip = lore_wire::urc::model::Revision {
            id: sig("next"),
            number: 2,
            ..Default::default()
        };
        state.graph.insert(sig("next").to_vec(), tip);
        state.branches[0].latest = sig("next");
    }
    assert!(drawn(&app, &session).await);
    assert_eq!(scans(&fake), 2);
}

#[tokio::test]
async fn a_cached_bar_is_not_shown_to_a_page_whose_own_read_is_refused() {
    let (issuer, fake) = (FakeIssuer::start().await, repository());
    let (app, session) = portal(&issuer, &fake, patient()).await;
    assert!(drawn(&app, &session).await);

    fake.state.lock().unwrap().refuse_method = Some(("RevisionTree", Code::PermissionDenied));
    let (status, body) = limited(page(&app, &format!("/r/{REPO}"), &session)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!body.contains("Languages"), "{body}");
}

#[tokio::test]
async fn a_slow_scan_leaves_the_page_without_waiting_it_out_and_shows_on_a_later_view() {
    let (issuer, fake) = (FakeIssuer::start().await, repository());
    let gate = Arc::new(Semaphore::new(0));
    fake.state.lock().unwrap().held_whole = Some(Arc::clone(&gate));
    let (app, session) = portal(&issuer, &fake, Limits::default()).await;

    // The scan cannot end before the gate opens, so a page that waited it out would not answer in time.
    let first = tokio::time::timeout(Duration::from_secs(15), drawn(&app, &session)).await;
    assert_eq!(first.ok(), Some(false), "the page waited for the scan");
    gate.add_permits(1);
    let later = async {
        while !drawn(&app, &session).await {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), later)
        .await
        .expect("the finished scan shows");
    assert_eq!(scans(&fake), 1);
}

#[tokio::test]
async fn a_scan_past_the_entry_limit_stays_too_large_and_one_out_of_time_is_forgotten() {
    let pause = Duration::ZERO;
    let past_entries = Limits {
        pause,
        entries: 1,
        ..patient()
    };
    let past_time = Limits {
        pause,
        time: Duration::from_millis(100),
        ..patient()
    };
    for (limits, late, run) in [(past_entries, None, 1), (past_time, Some(Duration::from_secs(30)), 2)] {
        let (issuer, fake) = (FakeIssuer::start().await, repository());
        fake.state.lock().unwrap().late_whole = late;
        let (app, session) = portal(&issuer, &fake, limits).await;
        assert!(!drawn(&app, &session).await);
        assert!(!drawn(&app, &session).await);
        assert_eq!(scans(&fake), run);
    }
}

#[tokio::test]
async fn a_pinned_page_shows_a_cached_bar_and_never_starts_a_scan() {
    let (issuer, fake) = (FakeIssuer::start().await, repository());
    let (app, session) = portal(&issuer, &fake, patient()).await;
    // The fake's RevisionInfo knows the tip of `main`, which the URL names.
    let tip = lore_wire::lore::thin_client::v1::Revision {
        signature: vec![1; 32].into(),
        number: 1,
        ..Default::default()
    };
    fake.state.lock().unwrap().revisions.insert(vec![1; 32], tip);
    let pinned = format!("?rev={}", "01".repeat(32));

    assert!(!drawn_at(&app, &session, &pinned).await);
    assert_eq!(scans(&fake), 0);
    assert!(drawn(&app, &session).await);
    assert!(drawn_at(&app, &session, &pinned).await);
    assert_eq!(scans(&fake), 1);
}

#[tokio::test]
async fn a_failed_scan_is_tried_again_only_after_its_pause() {
    let (issuer, fake) = (FakeIssuer::start().await, repository());
    fake.state.lock().unwrap().refuse_whole = Some(Code::Internal);
    let retry = Duration::from_secs(2);
    let (app, session) = portal(&issuer, &fake, Limits { retry, ..patient() }).await;

    assert!(!drawn(&app, &session).await);
    fake.state.lock().unwrap().refuse_whole = None;
    assert!(!drawn(&app, &session).await);
    assert_eq!(scans(&fake), 1);
    tokio::time::sleep(retry).await;
    assert!(drawn(&app, &session).await);
    assert_eq!(scans(&fake), 2);
}

async fn never() -> Result<Walk, LoreError> {
    std::future::pending().await
}

async fn counted() -> Result<Walk, LoreError> {
    let mut tally = Tally::default();
    tally.add(&file("a.rs", 1));
    Ok(Walk::Whole(tally))
}

async fn too_slow() -> Result<Walk, LoreError> {
    Ok(Walk::TooSlow)
}

async fn too_many() -> Result<Walk, LoreError> {
    Ok(Walk::TooMany)
}

/// Whether asking for `revision` of `repository` started a scan.
async fn started(languages: &Languages, repository: RepositoryId, revision: &[u8]) -> bool {
    let mut started = false;
    let scan = || {
        started = true;
        counted()
    };
    limited(languages.bar(repository, revision, true, scan)).await;
    started
}

#[tokio::test(start_paused = true)]
async fn a_scan_that_hits_a_limit_pauses_its_repository_and_no_other() {
    let languages = Languages::default();
    let (slow, large, other) = (RepositoryId([1; 16]), RepositoryId([2; 16]), RepositoryId([3; 16]));
    assert!(limited(languages.bar(slow, b"a", true, too_slow)).await.is_none());
    assert!(limited(languages.bar(large, b"a", true, too_many)).await.is_none());

    tokio::time::advance(Duration::from_secs(599)).await;
    for repository in [slow, large] {
        assert!(!started(&languages, repository, b"a").await);
        assert!(!started(&languages, repository, b"b").await);
    }
    assert!(started(&languages, other, b"a").await);

    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(started(&languages, slow, b"a").await, "a timeout is forgotten");
    assert!(
        !started(&languages, large, b"a").await,
        "too large stays for its revision"
    );
    assert!(started(&languages, large, b"b").await);
}

#[tokio::test(start_paused = true)]
async fn a_third_scan_at_once_is_refused_without_being_remembered() {
    let languages = Languages {
        limits: Limits {
            wait: Duration::from_millis(50),
            ..Limits::default()
        },
        ..Languages::default()
    };
    let repository = RepositoryId([1; 16]);
    assert!(limited(languages.bar(repository, b"a", true, never)).await.is_none());
    assert!(
        limited(languages.bar(repository, b"b", true, counted)).await.is_some(),
        "a finished scan frees its place"
    );
    assert!(limited(languages.bar(repository, b"c", true, never)).await.is_none());

    assert!(!started(&languages, repository, b"d").await);
    assert!(
        limited(languages.bar(repository, b"b", true, never)).await.is_some(),
        "a kept result needs no place"
    );
}

#[tokio::test(start_paused = true)]
async fn the_oldest_result_is_dropped_past_the_bound() {
    let languages = Languages {
        limits: Limits {
            kept: 2,
            ..Limits::default()
        },
        ..Languages::default()
    };
    let repository = RepositoryId([1; 16]);
    for revision in [b"a", b"b", b"c"] {
        assert!(limited(languages.bar(repository, revision, true, counted))
            .await
            .is_some());
    }
    let state = super::lock(&languages.state);
    assert_eq!(state.results.len(), 2);
    assert!(!state.results.contains_key(&(repository, b"a".to_vec())));
}
