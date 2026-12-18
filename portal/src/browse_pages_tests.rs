//! The browse routes end to end over the fake issuer and the fake loreserver: a path that is not
//! clean, a repository the user may not read, a path under a link mount, a file past the cut of its
//! folder's level and a lookup there that runs out of time, a cut folder's README, a fresh branch's
//! head, a history page continued from a revision that is not the default branch's, an empty
//! repository, a folder a `/blob/` URL names, redirected to its folder page, and the list's `?q=`
//! filter, a query that does not parse filtering nothing; the file page's lock read through
//! `lorehub.locks` when `Query` is unavailable, "mine" by the user id, unknown past the page cap and when `lorehub.locks` fails; the Clone panel's
//! "Connect a device" link to the configured issuer's device approval page; an unavailable or failed page's status code and request id (the response's
//! `x-request-id`, never the client's) and its Retry link.

use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::model::v1::Fragment;
use lore_wire::lore::thin_client::v1::revision_tree_request::Query as TreeAt;
use lore_wire::lore::thin_client::v1::{NodeType, RevisionTreeResponse};
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use super::clean;
use super::tests::{
    forked, get, hex, lore, methods, node, page, portal, portal_scanning, redirect, retry_button, rooted, sig,
    signed_in, signed_in_over, typed, REPO, STALE,
};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::fake_lore::{FakeLore, Seen};
use crate::lore::{LISTING_CAP, SCAN_BOUND};
use crate::session::SESSION_COOKIE;

const OTHER: &str = "fedcba9876543210fedcba9876543210";

#[test]
fn a_path_with_a_dot_segment_an_empty_segment_or_a_control_character_is_not_clean() {
    for bad in [
        "", "/", "..", ".", "a/../b", "a/./b", "../a", "a//b", "/a", "a/\u{1}b", "a\tb", "a/\u{7f}",
    ] {
        assert_eq!(clean(bad), None, "{bad:?}");
    }
    assert_eq!(clean("Content/Maps/"), Some("Content/Maps".to_string()));
    assert_eq!(clean("a/...b/c.txt"), Some("a/...b/c.txt".to_string()));
}

#[tokio::test]
async fn an_encoded_dot_segment_is_not_found_before_any_lore_call() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let (app, session) = portal(&issuer, &fake).await;
    for path in [
        "blob/a/%2e%2e/b.txt",
        "blob/a/%2E%2E",
        "tree/%2e%2e",
        "blob/a/%2e/b.txt",
        "blob/a%2F%2Fb",
    ] {
        let (status, body) = page(&app, &format!("/r/{REPO}/{path}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(body.contains("Not found"), "{path}: {body}");
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
}

#[tokio::test]
async fn a_repository_lore_list_names_opens_on_the_default_branch_loreservers_record_names() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("a.txt", 0)]);
    let (app, cookie, session) = signed_in(&issuer, &fake, SCAN_BOUND).await;
    let (status, body) = page(&app, &format!("/r/{REPO}"), &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = methods(&fake);
    let exchanged = session.exchanged.lock().unwrap()[REPO].token.clone();
    let record = Seen {
        method: "RepositoryGet",
        partition: None,
        bearer: Some(format!("Bearer {exchanged}")),
        resources: Vec::new(),
    };
    assert_eq!(fake.seen().first(), Some(&record), "{asked:?}");
    assert!(asked.contains(&"BranchGet"), "{asked:?}");
}

#[tokio::test]
async fn the_clone_panel_links_the_configured_issuers_device_approval_page() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("a.txt", 0)]);
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let device = format!("{}/device", issuer.issuer.as_str().trim_end_matches('/'));
    let link = format!(r#"<a href="{device}" style="color: var(--accent)">Connect a device</a>"#);
    assert!(body.replace("&#x2f;", "/").contains(&link), "{body}");
}

#[tokio::test]
async fn a_repository_not_in_the_users_list_is_not_found_and_never_opened() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("a.txt", 0)]);
    let (app, session) = portal(&issuer, &fake).await;
    for path in [
        format!("/r/{OTHER}"),
        format!("/r/{OTHER}/blob/a.txt"),
        format!("/r/{OTHER}/tree/docs"),
    ] {
        let (status, body) = page(&app, &path, &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(body.contains("Not found"), "{path}: {body}");
    }
    assert_eq!(
        issuer.exchanges(),
        0,
        "no token is exchanged for a repository the user may not read"
    );
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
}

#[tokio::test]
async fn a_file_or_folder_under_a_link_mount_is_not_found_and_no_level_under_it_is_asked_for() {
    let issuer = FakeIssuer::start().await;
    // What loreserver streams for a prefix under the mount `Engine`: the linked repository's nodes,
    // a link nested there among them, and never the mount itself.
    let under = vec![
        node("Engine/a.txt", 1),
        typed("Engine/sub", NodeType::Directory, 1),
        typed("Engine/Nested", NodeType::Link, 2),
    ];
    let root = vec![
        typed("Engine", NodeType::Link, 1),
        typed("docs", NodeType::Directory, 0),
    ];
    let fake = rooted(lore(under), root);
    fake.state
        .lock()
        .unwrap()
        .levels
        .insert("docs".to_string(), vec![node("docs/a.txt", 0)]);
    let (app, session) = portal(&issuer, &fake).await;
    for path in [
        "blob/Engine/a.txt",
        "tree/Engine",
        "tree/Engine/sub",
        "blob/Engine/sub/b.txt",
        "tree/Engine/Nested",
    ] {
        let (status, body) = page(&app, &format!("/r/{REPO}/{path}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(body.contains("Not found"), "{path}: {body}");
    }
    let asked: Vec<_> = fake
        .state
        .lock()
        .unwrap()
        .trees
        .iter()
        .map(|t| t.path_prefix.clone())
        .collect();
    assert!(
        asked.iter().all(Option::is_none),
        "only the root level is read: {asked:?}"
    );
    assert!(
        !methods(&fake).contains(&"Get"),
        "no content of a linked repository is read: {:?}",
        fake.seen()
    );

    // An own folder beside the mount is reached through the root level.
    let (status, body) = page(&app, &format!("/r/{REPO}/tree/docs"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("a.txt"), "{body}");
}

/// A level of 1,500 files under `big/`, cut at [`LISTING_CAP`]; entry 1,200 is `at_1200`, and
/// `big/f*.txt` with `*` an index fills the rest. The blob every node names reads `# big`.
fn big_folder(at_1200: RevisionTreeResponse) -> FakeLore {
    let mut level: Vec<_> = (0..1500).map(|i| node(&format!("big/f{i:04}.txt"), 0)).collect();
    level[1200] = at_1200;
    const { assert!(LISTING_CAP < 1200) };
    let fake = rooted(lore(level), vec![typed("big", NodeType::Directory, 0)]);
    let blob = Fragment {
        flags: 0,
        size_payload: 5,
        size_content: 5,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![7; 32], (blob, b"# big".to_vec()));
    fake
}

#[tokio::test]
async fn a_file_past_the_cut_of_its_folder_opens_and_a_missing_one_is_not_found() {
    let issuer = FakeIssuer::start().await;
    let fake = big_folder(node("big/past.txt", 0));
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/big/past.txt"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("past.txt") && body.contains("# big"), "{body}");
    assert!(methods(&fake).contains(&"Get"), "{:?}", fake.seen());
    // The search past the cut reads the same one level, without attribution.
    let search = fake.state.lock().unwrap().trees.last().cloned().unwrap();
    assert_eq!(
        (search.path_prefix.as_deref(), search.max_depth),
        (Some("big"), Some(1))
    );
    assert!(!search.include_last_revision);

    let (status, body) = page(&app, &format!("/r/{REPO}/blob/big/gone.txt"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body.contains(">Not found<") && !body.contains("too large to search"),
        "{body}"
    );
}

/// Whether `fake`'s lookup, its third `RevisionTree` call (after the root level that reaches
/// `big` and `big`'s listing), has streamed the whole level.
fn lookup_drained(fake: &FakeLore) -> bool {
    fake.state.lock().unwrap().drained.contains(&2)
}

/// The page for a missing file of `fake`'s big folder, whose lookup stream never ends: once it has
/// sent the whole level only a deadline ends the lookup, and the paused clock then jumps to the
/// earliest one instead of a real wait.
async fn page_past_the_level(issuer: &FakeIssuer, fake: &FakeLore) -> (StatusCode, String) {
    let (app, session) = portal(issuer, fake).await;
    let path = format!("/r/{REPO}/blob/big/gone.txt");
    let request = tokio::spawn(async move { page(&app, &path, &session).await });
    let drained = async {
        while !lookup_drained(fake) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), drained)
        .await
        .expect("the lookup streamed the level");
    tokio::time::pause();
    request.await.unwrap()
}

#[tokio::test]
async fn a_lookup_whose_stream_goes_silent_after_the_header_says_the_folder_is_too_large() {
    // loreserver computes a whole level before it streams the first node, so a large level is a
    // header and then silence; past the scan time that is a folder too large, not the retry page.
    let issuer = FakeIssuer::start().await;
    let fake = big_folder(node("big/past.txt", 0));
    fake.state.lock().unwrap().endless_tree = true;
    let (status, body) = page_past_the_level(&issuer, &fake).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("This folder is too large to search"), "{body}");
    assert!(!body.contains("Lore is not answering"), "{body}");
    assert!(!methods(&fake).contains(&"Get"), "{:?}", fake.seen());
}

#[tokio::test]
async fn a_cut_folder_shows_no_readme_past_its_cut_and_never_searches_for_one() {
    let issuer = FakeIssuer::start().await;
    let fake = big_folder(node("big/ReadMe.md", 0));
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/tree/big"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("This folder is too large to check for a README"),
        "{body}"
    );
    let named = body.contains("ReadMe.md") || body.contains(">big</h1>");
    assert!(!named, "the README is neither named nor shown: {body}");
    // The root level is read to reach `big`, and `big` once, for its listing; nothing reads it past
    // the cut.
    assert_eq!(fake.state.lock().unwrap().trees.len(), 2);
    assert!(!methods(&fake).contains(&"Get"), "{:?}", fake.seen());
}

#[tokio::test]
async fn a_file_past_the_scan_bound_says_so_and_a_linked_node_past_the_cut_is_not_found() {
    let issuer = FakeIssuer::start().await;
    let fake = big_folder(node("big/past.txt", 0));
    let (app, session) = portal_scanning(&issuer, &fake, 1100).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/big/past.txt"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body.contains("This folder is too large to search") && !body.contains(">Not found<"),
        "{body}"
    );
    assert!(!methods(&fake).contains(&"Get"), "{:?}", fake.seen());

    // What loreserver streams of a link mounted in the level: the linked repository's nodes.
    let fake = big_folder(node("big/past.txt", 1));
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/big/past.txt"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains(">Not found<"), "{body}");
    assert!(
        !methods(&fake).contains(&"Get"),
        "no content of a linked repository is read: {:?}",
        fake.seen()
    );
}

#[tokio::test]
async fn a_missing_file_of_a_whole_folder_is_not_found() {
    let issuer = FakeIssuer::start().await;
    let root = vec![typed("small", NodeType::Directory, 0)];
    let fake = rooted(lore(vec![node("small/a.txt", 0)]), root);
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/small/gone.txt"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body.contains(">Not found<") && !body.contains("too large to search"),
        "{body}"
    );
}

#[tokio::test]
async fn a_readme_that_fails_to_read_leaves_the_folder_without_it_and_shows_the_stale_banner() {
    let issuer = FakeIssuer::start().await;
    let fake = rooted(lore(Vec::new()), vec![node("README.md", 0)]);
    let blob = Fragment {
        flags: 0,
        size_payload: 9,
        size_content: 9,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![7; 32], (blob, b"Read me 1".to_vec()));
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}");
    let (status, body) = page(&app, &path, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("Read me 1") && !body.contains(STALE),
        "the README was read: {body}"
    );
    fake.state.lock().unwrap().refuse_method = Some(("Get", tonic::Code::Unavailable));
    let (status, body) = page(&app, &path, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("Read me 1"), "{body}");
    assert!(
        body.contains(STALE) && body.contains(&retry_button(&path)),
        "a README left out is partial: {body}"
    );
}

#[tokio::test]
async fn a_readme_link_to_a_folder_without_a_trailing_slash_redirects_to_the_folder_page() {
    let issuer = FakeIssuer::start().await;
    let root = vec![
        node("README.md", 0),
        typed("d", NodeType::Directory, 0),
        typed("Engine", NodeType::Link, 1),
    ];
    let fake = rooted(lore(Vec::new()), root);
    {
        let mut state = fake.state.lock().unwrap();
        let readme = b"[d](d)";
        let blob = Fragment {
            flags: 0,
            size_payload: 6,
            size_content: 6,
        };
        state.blobs.insert(vec![7; 32], (blob, readme.to_vec()));
        state.levels.insert("d".to_string(), vec![node("d/inner.txt", 0)]);
    }
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let link = format!("/r/{REPO}/blob/d");
    assert!(
        body.contains(&format!("href=\"{link}\"")),
        "the README names the folder as a file: {body}"
    );

    let folder = redirect(&app, &link, &session).await;
    assert_eq!(folder, format!("/r/{REPO}/tree/d"));
    let (status, body) = page(&app, &folder, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("inner.txt"), "{body}");

    // A link mount at the path is no folder of this repository.
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/Engine"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains(">Not found<"), "{body}");
}

#[tokio::test]
async fn a_folder_named_as_a_file_past_the_cut_redirects_and_a_linked_one_is_not_found() {
    let issuer = FakeIssuer::start().await;
    let fake = big_folder(typed("big/a b", NodeType::Directory, 0));
    let (app, session) = portal(&issuer, &fake).await;
    let folder = redirect(&app, &format!("/r/{REPO}/blob/big/a%20b"), &session).await;
    assert_eq!(folder, format!("/r/{REPO}/tree/big/a%20b"));
    assert!(!methods(&fake).contains(&"Get"), "{:?}", fake.seen());

    // What loreserver streams of a link mounted in the level: the linked repository's nodes.
    let fake = big_folder(typed("big/a b", NodeType::Directory, 1));
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/big/a%20b"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains(">Not found<"), "{body}");
}

#[tokio::test]
async fn a_folder_or_file_whose_parent_level_is_too_large_to_search_says_so() {
    let issuer = FakeIssuer::start().await;
    // `zz` stands past the scan bound of the root level, so reaching it gives up (D12 Q24).
    let mut root: Vec<_> = (0..200).map(|i| node(&format!("f{i:04}.txt"), 0)).collect();
    root.push(typed("zz", NodeType::Directory, 0));
    let fake = rooted(lore(vec![node("zz/a.txt", 0)]), root);
    let (app, session) = portal_scanning(&issuer, &fake, 100).await;
    for path in ["tree/zz", "blob/zz/a.txt", "tree/zz/sub"] {
        let (status, body) = page(&app, &format!("/r/{REPO}/{path}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(
            body.contains("This folder is too large to search") && !body.contains(">Not found<"),
            "{path}: {body}"
        );
    }
    let asked: Vec<_> = fake
        .state
        .lock()
        .unwrap()
        .trees
        .iter()
        .map(|t| t.path_prefix.clone())
        .collect();
    assert!(
        asked.iter().all(Option::is_none),
        "only the root level is read: {asked:?}"
    );
}

#[tokio::test]
async fn an_empty_repository_answers_the_empty_page_and_reads_no_tree() {
    let issuer = FakeIssuer::start().await;
    // loreserver's latest of a branch nothing was pushed to is 32 zero bytes; empty names none too.
    for latest in [Bytes::from_static(&[0; 32]), Bytes::new()] {
        let fake = lore(vec![node("a.txt", 0)]);
        fake.state.lock().unwrap().branches[0].latest = latest.clone();
        let (app, session) = portal(&issuer, &fake).await;
        for path in ["", "/tree/docs", "/blob/a.txt", "/blob/docs/a.txt"] {
            let (status, body) = page(&app, &format!("/r/{REPO}{path}"), &session).await;
            assert_eq!(status, StatusCode::OK, "{latest:?} {path}: {body}");
            assert!(body.contains("This repository is empty"), "{latest:?} {path}: {body}");
            // The Files tab with the quick start of the configured clone host, not the state page.
            let body = body.replace("&#x2f;", "/");
            assert!(
                body.contains(r#"<a class="tab on" href="/r/0123456789abcdef0123456789abcdef">Files</a>"#),
                "{body}"
            );
            for command in [
                "lore login lore://lore.example",
                "lore clone lore://lore.example/game",
                "cd ./game",
            ] {
                assert!(body.contains(command), "{latest:?} {path} {command}: {body}");
            }
        }
        let (status, body) = page(&app, &format!("/r/{REPO}/history"), &session).await;
        assert_eq!(status, StatusCode::OK, "{latest:?}: {body}");
        assert!(body.contains("No revisions."), "{latest:?}: {body}");
        let (status, body) = page(&app, &format!("/r/{REPO}/branches"), &session).await;
        assert_eq!(status, StatusCode::OK, "{latest:?}: {body}");
        let called = methods(&fake);
        assert!(
            !called.contains(&"RevisionTree") && !called.contains(&"RevisionInfo"),
            "{latest:?}: {called:?}"
        );
    }
}

/// `lore` whose `main` names the revision `tip` as its latest.
fn at_tip(tree: Vec<RevisionTreeResponse>) -> FakeLore {
    let fake = lore(tree);
    fake.state.lock().unwrap().branches[0].latest = sig("tip");
    fake
}

#[tokio::test]
async fn every_tree_request_of_a_page_names_the_revision_the_branch_named_when_the_page_opened() {
    let issuer = FakeIssuer::start().await;
    let fake = rooted(
        at_tip(vec![node("docs/sub/a.txt", 0)]),
        vec![typed("docs", NodeType::Directory, 0)],
    );
    let blob = Fragment {
        flags: 0,
        size_payload: 5,
        size_content: 5,
    };
    {
        let mut state = fake.state.lock().unwrap();
        state
            .levels
            .insert("docs".to_string(), vec![typed("docs/sub", NodeType::Directory, 0)]);
        state.blobs.insert(vec![7; 32], (blob, b"# doc".to_vec()));
    }
    let (app, session) = portal(&issuer, &fake).await;
    for path in ["blob/docs/sub/a.txt", "tree/docs/sub"] {
        let (status, body) = page(&app, &format!("/r/{REPO}/{path}"), &session).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert!(body.contains("a.txt"), "{path}: {body}");
    }
    let trees = fake.state.lock().unwrap().trees.clone();
    assert_eq!(trees.len(), 6, "each page reads the root, docs and docs/sub: {trees:?}");
    for asked in &trees {
        assert_eq!(asked.query, Some(TreeAt::Signature(sig("tip"))), "{asked:?}");
    }
}

#[tokio::test]
async fn a_push_between_two_tree_requests_of_a_page_leaves_the_page_on_the_revision_it_opened() {
    // The push after the first RevisionTree call makes the own folder `docs` a mount: a request for
    // the tip would then stream the linked repository under `docs`, its nested link `Nested` among it.
    let issuer = FakeIssuer::start().await;
    let fake = rooted(at_tip(Vec::new()), vec![typed("docs", NodeType::Directory, 0)]);
    {
        let mut state = fake.state.lock().unwrap();
        state.levels.insert("docs".to_string(), vec![node("docs/guide.md", 0)]);
        let mut pushed = std::collections::HashMap::new();
        pushed.insert(String::new(), vec![typed("docs", NodeType::Link, 1)]);
        pushed.insert(
            "docs".to_string(),
            vec![node("docs/a.txt", 1), typed("docs/Nested", NodeType::Link, 2)],
        );
        state.pushed = Some(pushed);
    }
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/tree/docs"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("guide.md") && !body.contains("Nested"), "{body}");
    assert_eq!(
        fake.state.lock().unwrap().trees.len(),
        2,
        "the level is read past the push"
    );
}

#[tokio::test]
async fn a_fresh_branch_shows_the_head_its_latest_names() {
    let issuer = FakeIssuer::start().await;
    let fake = forked();
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/branches"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, row) = body.split_once(">feature</span>").expect("a feature row");
    let row = &row[..row.find("</tr>").unwrap()];
    assert!(row.contains("rev:1") && row.contains("commit m1"), "{row}");
    // lorehub.users names no one here: the author is unknown, with no initials made of those words.
    assert!(
        row.contains(r#">?</span>unknown user</span>"#) && !row.contains("marta.k"),
        "{row}"
    );
}

#[tokio::test]
async fn a_history_page_continued_from_an_unknown_revision_or_another_branchs_is_not_found() {
    let issuer = FakeIssuer::start().await;
    let fake = forked();
    let (app, session) = portal(&issuer, &fake).await;
    for older in [sig("gone"), sig("f9")] {
        let (status, body) = page(&app, &format!("/r/{REPO}/history?older={}", hex(&older)), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{older:?}: {body}");
        assert!(body.contains("Not found"), "{older:?}: {body}");
    }
    assert!(!methods(&fake).contains(&"BranchRevisionList"), "{:?}", fake.seen());

    let (status, body) = page(&app, &format!("/r/{REPO}/history?older={}", hex(&sig("m0"))), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("commit m0") && !body.contains("commit m1"), "{body}");
}

#[tokio::test]
async fn the_list_filter_keeps_a_matching_row_and_drops_one_that_does_not_match() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, "/repositories?q=gam", &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&format!("&#x2f;r&#x2f;{REPO}")), "{body}");
    let (status, body) = page(&app, "/repositories?q=zzz", &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(&format!("&#x2f;r&#x2f;{REPO}")), "{body}");
    assert!(body.contains("No repositories match"), "{body}");
}

#[tokio::test]
async fn a_list_query_that_does_not_parse_renders_the_unfiltered_page() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, "/repositories?q=zzz&q=yyy", &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<html"), "{body}");
    assert!(body.contains(&format!("&#x2f;r&#x2f;{REPO}")), "{body}");
}

/// A lock row of `lorehub.locks` on `path` held by `owner_id`.
fn lock_row(path: &str, owner_id: &str) -> serde_json::Value {
    serde_json::json!({
        "repository": REPO,
        "repository_name": "game",
        "branch": "main",
        "path": path,
        "owner_id": owner_id,
        "owner_handle": "marta.k",
        "locked_at": null,
        "stale": false,
    })
}

#[tokio::test]
async fn without_query_the_file_page_reads_its_lock_through_lore_locks_and_knows_its_own_by_user_id() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("hero.psd", 0)]);
    fake.state.lock().unwrap().refuse_method = Some(("Query", tonic::Code::Unavailable));
    let blob = Fragment {
        flags: 0,
        size_payload: 3,
        size_content: 3,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![7; 32], (blob, vec![0xff, 0xfe, 0x00]));
    let gateway = FakeGateway::over(&fake);
    {
        let mut state = gateway.state.lock().unwrap();
        state.page = 1;
        state.locks = vec![lock_row("other.psd", "user-9"), lock_row("hero.psd", USER_ID)];
    }
    let (app, cookie, session) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    let path = format!("/r/{REPO}/blob/hero.psd");

    let (status, body) = page(&app, &path, &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Locked by you"), "{body}");
    let bearer = format!("Bearer {}", session.login.lock().await.access_token);
    let asked: Vec<_> = gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/locks/list"))
        .collect();
    let cursors: Vec<_> = asked
        .iter()
        .map(|c| c.body["cursor"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(cursors, ["", "1"], "the lock is on the second page");
    for call in &asked {
        assert_eq!(call.path, format!("/lorehub/repositories/{REPO}/locks/list"));
        assert_eq!(call.body["branch"], "main");
        assert_eq!(call.bearer.as_deref(), Some(bearer.as_str()));
    }

    // The session's handle as the owner id is another user's lock.
    gateway.state.lock().unwrap().locks = vec![lock_row("hero.psd", HANDLE)];
    let (_, body) = page(&app, &path, &cookie).await;
    assert!(
        body.contains("Locked by marta.k") && !body.contains("Locked by you"),
        "{body}"
    );

    gateway.state.lock().unwrap().locks_status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
    let (status, body) = page(&app, &path, &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Lock state unavailable"), "{body}");
}

/// The fakes of a signed-in file page on the binary `hero.psd`, one lock row per `lorehub.locks` page, loreserver's
/// `Query` unavailable so the page walks `lorehub.locks`.
async fn lock_page_fixture() -> (Router, String, FakeGateway, FakeIssuer) {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("hero.psd", 0)]);
    fake.state.lock().unwrap().refuse_method = Some(("Query", tonic::Code::Unavailable));
    let blob = Fragment {
        flags: 0,
        size_payload: 3,
        size_content: 3,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![7; 32], (blob, vec![0xff, 0xfe, 0x00]));
    let gateway = FakeGateway::over(&fake);
    gateway.state.lock().unwrap().page = 1;
    let (app, cookie, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    (app, cookie, gateway, issuer)
}

/// The `lorehub.locks` calls `gateway` took.
fn lock_reads(gateway: &FakeGateway) -> usize {
    gateway
        .calls()
        .iter()
        .filter(|c| c.path.ends_with("/locks/list"))
        .count()
}

#[tokio::test]
async fn a_file_lock_past_the_page_cap_is_unknown_and_the_read_stops_at_the_cap() {
    let (app, cookie, gateway, _issuer) = lock_page_fixture().await;
    // More pages than the cap, none of them on hero.psd.
    let rows = (0..=super::file_page::LOCK_PAGES)
        .map(|i| lock_row(&format!("f{i}.psd"), "user-9"))
        .collect();
    gateway.state.lock().unwrap().locks = rows;

    let (status, body) = page(&app, &format!("/r/{REPO}/blob/hero.psd"), &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Lock state unavailable"), "{body}");
    assert_eq!(lock_reads(&gateway), super::file_page::LOCK_PAGES);
}

#[tokio::test]
async fn a_file_lock_lore_locks_does_not_find_is_unknown_on_a_page_that_still_answers() {
    let (app, cookie, gateway, _issuer) = lock_page_fixture().await;
    gateway.state.lock().unwrap().locks_status = Some((StatusCode::NOT_FOUND, String::new()));

    let (status, body) = page(&app, &format!("/r/{REPO}/blob/hero.psd"), &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Lock state unavailable"), "{body}");
    assert_eq!(lock_reads(&gateway), 1);
}

/// The `x-request-id` of `response`.
fn request_id(response: &Response) -> String {
    response.headers()["x-request-id"].to_str().unwrap().to_string()
}

#[tokio::test]
async fn an_unavailable_or_failed_page_names_its_status_code_and_the_request_id_of_its_response() {
    let path = format!("/r/{REPO}?branch=main");
    for (code, status) in [
        (tonic::Code::Unavailable, StatusCode::SERVICE_UNAVAILABLE),
        (tonic::Code::Internal, StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let issuer = FakeIssuer::start().await;
        let fake = lore(vec![node("README.txt", 0)]);
        fake.state.lock().unwrap().refuse = Some(code);
        let (app, cookie) = portal(&issuer, &fake).await;
        // An incoming id is dropped: the portal's own is on the page and in the header.
        let request = Request::get(&path)
            .header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"))
            .header("x-request-id", "req-from-the-client");
        let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), status);
        let id = request_id(&response);
        assert!(id.len() == 12 && id.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        let body = String::from_utf8(to_bytes(response.into_body(), 1 << 22).await.unwrap().to_vec()).unwrap();
        let named = format!(
            r#"The request failed with <span class="mono">{}</span>."#,
            status.as_u16()
        );
        assert!(body.contains(&named), "{body}");
        assert!(
            body.contains(&format!(r#"Request id <span class="mono">req:{id}</span>."#)),
            "{body}"
        );
        assert!(!body.contains("req-from-the-client"), "{body}");
        assert!(
            !body.contains("refused by the fake"),
            "the error's message stays out: {body}"
        );
        assert!(body.contains(&retry_button(&path)), "{body}");

        let again = get(&app, &path, &cookie).await;
        assert_eq!(again.status(), status);
        assert_ne!(request_id(&again), id, "each request gets its own id");
    }
}

#[tokio::test]
async fn an_answer_missing_its_branch_is_the_failed_page_with_its_status_and_request_id_not_a_not_found() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("README.txt", 0)]);
    fake.state.lock().unwrap().hollow = Some("BranchGet");
    let (app, cookie) = portal(&issuer, &fake).await;
    let response = get(&app, &format!("/r/{REPO}?branch=main"), &cookie).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let id = request_id(&response);
    let body = String::from_utf8(to_bytes(response.into_body(), 1 << 22).await.unwrap().to_vec()).unwrap();
    assert!(body.contains("Could not load this page"), "{body}");
    assert!(
        body.contains(r#"The request failed with <span class="mono">500</span>."#),
        "{body}"
    );
    assert!(
        body.contains(&format!(r#"Request id <span class="mono">req:{id}</span>."#)),
        "{body}"
    );
}

#[tokio::test]
async fn a_not_found_page_names_no_request_id_but_its_response_carries_one() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("README.txt", 0)]);
    let (app, cookie) = portal(&issuer, &fake).await;
    let response = get(&app, &format!("/r/{OTHER}"), &cookie).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let id = request_id(&response);
    let body = String::from_utf8(to_bytes(response.into_body(), 1 << 22).await.unwrap().to_vec()).unwrap();
    assert!(!body.contains("Request id") && !body.contains(&id), "{body}");
}
