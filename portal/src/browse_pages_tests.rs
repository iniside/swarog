//! The browse routes end to end over the fake issuer and the fake loreserver: a path that is not
//! clean, a repository the user may not read, a path under a link mount, a file past the cut of its
//! folder's level and a lookup there that runs out of time, a cut folder's README, a fresh branch's
//! head, a history page continued from a revision that is not the default branch's, an empty
//! repository, a folder a `/blob/` URL names, redirected to its folder page, and the list's `?q=`
//! filter, a query that does not parse filtering nothing; the file page's lock read through
//! `lorehub.locks` when `Query` is unavailable, "mine" by the user id, unknown past the page cap and when `lorehub.locks` fails; the Clone panel's
//! "Connect a device" link to the configured issuer's device approval page; a Files tab page pinned by `?rev=` (read at
//! that revision, `rev` over `branch`, Not found for an unknown or malformed one, no lock) and the History and
//! Revision pages' links to it; an unavailable or failed page's status code and request id (the response's
//! `x-request-id`, never the client's) and its Retry link.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::model::v1::{Address, Branch, BranchPoint, Fragment, Repository, RevisionIdentifier};
use lore_wire::lore::thin_client::v1::revision_tree_request::Query as TreeAt;
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{NodeType, Revision, RevisionTreeResponse, TreeNode, TreeRevision};
use lore_wire::urc::model::Revision as ListedRevision;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use super::clean;
use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::fake_lore::{FakeLore, Seen};
use crate::lore::{LISTING_CAP, SCAN_BOUND};
use crate::merge_request_pages::tests::branch_hex;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

pub(crate) const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";

pub(super) fn node(path: &str, link_repository_index: u32) -> RevisionTreeResponse {
    let node = TreeNode {
        path: path.to_string(),
        node_type: NodeType::File as i32,
        address: Some(Address {
            hash: Bytes::from_static(&[7; 32]),
            context: Bytes::new(),
        }),
        link_repository_index,
        ..Default::default()
    };
    RevisionTreeResponse {
        payload: Some(Payload::Node(node)),
    }
}

/// A tree node of `node_type` at `path`, with no address.
pub(super) fn typed(path: &str, node_type: NodeType, link_repository_index: u32) -> RevisionTreeResponse {
    let node = TreeNode {
        path: path.to_string(),
        node_type: node_type as i32,
        link_repository_index,
        ..Default::default()
    };
    RevisionTreeResponse {
        payload: Some(Payload::Node(node)),
    }
}

/// `fake` whose root level is `root`; every other level stays its `tree`.
pub(super) fn rooted(fake: FakeLore, root: Vec<RevisionTreeResponse>) -> FakeLore {
    fake.state.lock().unwrap().levels.insert(String::new(), root);
    fake
}

/// A fake loreserver holding repository `REPO` with branch `main`, whose tree stream is `tree`.
pub(crate) fn lore(tree: Vec<RevisionTreeResponse>) -> FakeLore {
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
    let main = Branch {
        id: Bytes::from_static(b"main-id"),
        name: "main".to_string(),
        latest: Bytes::from_static(&[1; 32]),
        ..Default::default()
    };
    state.branches = vec![main];
    state.tree = tree;
    drop(state);
    fake
}

/// The portal over `issuer` and `fake`, and the cookie of a session signed in there.
pub(crate) async fn portal(issuer: &FakeIssuer, fake: &FakeLore) -> (Router, String) {
    portal_scanning(issuer, fake, SCAN_BOUND).await
}

/// [`portal`] whose lookups past a cut read at most `scan_bound` messages of a level.
async fn portal_scanning(issuer: &FakeIssuer, fake: &FakeLore, scan_bound: usize) -> (Router, String) {
    let (app, id, _) = signed_in(issuer, fake, scan_bound).await;
    (app, id)
}

/// [`portal_scanning`], and the signed-in session.
async fn signed_in(issuer: &FakeIssuer, fake: &FakeLore, scan_bound: usize) -> (Router, String, Arc<Session>) {
    signed_in_over(issuer, fake, &FakeGateway::over(fake), scan_bound).await
}

/// [`portal`] through `gateway`.
pub(crate) async fn portal_over(issuer: &FakeIssuer, fake: &FakeLore, gateway: &FakeGateway) -> (Router, String) {
    let (app, id, _) = signed_in_over(issuer, fake, gateway, SCAN_BOUND).await;
    (app, id)
}

/// [`signed_in`] through `gateway`.
pub(crate) async fn signed_in_over(
    issuer: &FakeIssuer,
    fake: &FakeLore,
    gateway: &FakeGateway,
    scan_bound: usize,
) -> (Router, String, Arc<Session>) {
    let addr = fake.serve(None).await;
    let gateway = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gateway}"));
    let mut portal = Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    portal.lore.scan_bound = scan_bound;
    let portal = Arc::new(portal);
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires,
    };
    let id = random_token();
    let session = Session::new(USER_ID.to_string(), HANDLE.to_string(), login);
    portal.sessions.insert(id.clone(), session.clone(), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    (app, id, session)
}

pub(super) async fn get(app: &Router, path: &str, session: &str) -> Response {
    let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={session}"));
    app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
}

/// The status and body of `path`.
pub(crate) async fn page(app: &Router, path: &str, session: &str) -> (StatusCode, String) {
    let response = get(app, path, session).await;
    let status = response.status();
    let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

fn methods(fake: &FakeLore) -> Vec<&'static str> {
    fake.seen().into_iter().map(|seen| seen.method).collect()
}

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

/// Where `path` redirects to; panics unless it answers 303 See Other.
pub(super) async fn redirect(app: &Router, path: &str, session: &str) -> String {
    let response = get(app, path, session).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
    response.headers()[header::LOCATION].to_str().unwrap().to_string()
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

/// `lore` with a `main` of two revisions, m0 and m1, and `feature` forked from main at m1 with no
/// revision of its own; RevisionInfo knows m0, m1 and f9, a revision of another branch.
pub(super) fn forked() -> FakeLore {
    let fake = lore(Vec::new());
    let mut state = fake.state.lock().unwrap();
    let (main_id, feature_id) = (Bytes::from_static(b"main-id"), Bytes::from_static(b"feature-id"));
    let main = Branch {
        id: main_id.clone(),
        name: "main".to_string(),
        latest: sig("m1"),
        ..Default::default()
    };
    let fork = BranchPoint {
        branch_id: main_id.clone(),
        revision_signature: sig("m1"),
    };
    let feature = Branch {
        id: feature_id.clone(),
        name: "feature".to_string(),
        latest: sig("m1"),
        stack: vec![fork],
        ..Default::default()
    };
    state.branches = vec![main, feature];
    for (name, parent, number) in [("m0", None, 0), ("m1", Some("m0"), 1)] {
        let listed = ListedRevision {
            id: sig(name),
            commit_message: format!("commit {name}"),
            parent_self: parent.map(sig),
            number,
            ..Default::default()
        };
        state.graph.insert(sig(name).to_vec(), listed);
    }
    for (name, branch, number) in [("m0", &main_id, 0), ("m1", &main_id, 1), ("f9", &feature_id, 9)] {
        let revision = Revision {
            signature: sig(name),
            identifier: Some(RevisionIdentifier {
                branch_id: branch.clone(),
                number,
            }),
            commit_message: format!("commit {name}"),
            created_by: "marta.k".to_string(),
            number,
            ..Default::default()
        };
        state.revisions.insert(sig(name).to_vec(), revision);
    }
    drop(state);
    fake
}

pub(crate) fn sig(name: &str) -> Bytes {
    Bytes::from(name.as_bytes().to_vec())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
    let rows = (0..=super::LOCK_PAGES)
        .map(|i| lock_row(&format!("f{i}.psd"), "user-9"))
        .collect();
    gateway.state.lock().unwrap().locks = rows;

    let (status, body) = page(&app, &format!("/r/{REPO}/blob/hero.psd"), &cookie).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Lock state unavailable"), "{body}");
    assert_eq!(lock_reads(&gateway), super::LOCK_PAGES);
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

/// A user id lore attributes revisions to; a page without its name shows "unknown user", never any of it.
const MARTA: &str = "4f1c2a9e-0000-4000-8000-00000000marta";
const MARTA_HANDLE: &str = "Marta#4242";

/// [`forked`] with every revision authored by `MARTA` and a root level of `guide.md`, last changed by m1.
fn authored() -> FakeLore {
    let fake = forked();
    let mut state = fake.state.lock().unwrap();
    for revision in state.graph.values_mut() {
        revision.created_by = MARTA.to_string();
    }
    for revision in state.revisions.values_mut() {
        revision.created_by = MARTA.to_string();
    }
    let m1 = state.revisions[&sig("m1").to_vec()].clone();
    let attribution = TreeRevision {
        index: 1,
        link_repository_index: 0,
        revision: Some(Box::new(m1)),
    };
    let guide = TreeNode {
        path: "guide.md".to_string(),
        node_type: NodeType::File as i32,
        address: Some(Address {
            hash: Bytes::from_static(&[7; 32]),
            context: Bytes::new(),
        }),
        last_revision_index: 1,
        ..Default::default()
    };
    state.blobs.insert(
        vec![7; 32],
        (
            Fragment {
                flags: 0,
                size_payload: 6,
                size_content: 6,
            },
            b"guide\n".to_vec(),
        ),
    );
    state.tree = vec![
        RevisionTreeResponse {
            payload: Some(Payload::Revision(attribution)),
        },
        RevisionTreeResponse {
            payload: Some(Payload::Node(guide)),
        },
    ];
    drop(state);
    fake
}

/// The pages that name a revision's author: history, revision, branches, folder and file.
fn authored_pages() -> [String; 5] {
    [
        format!("/r/{REPO}/history"),
        format!("/r/{REPO}/rev/{}", hex(&sig("m1"))),
        format!("/r/{REPO}/branches"),
        format!("/r/{REPO}"),
        format!("/r/{REPO}/blob/guide.md"),
    ]
}

/// The `lorehub.users` calls `gateway` took.
fn users_calls(gateway: &FakeGateway) -> Vec<Call> {
    gateway
        .calls()
        .into_iter()
        .filter(|c| c.path == format!("/lorehub/repositories/{REPO}/users"))
        .collect()
}

/// Opens each of [`authored_pages`] over [`authored`], through a gateway `lore_users` sets up: each answers 200 and
/// costs exactly one `lorehub.users` call for the one author, with the session's token; the body of each page.
async fn open_authored(lore_users: impl Fn(&mut crate::fake_gateway::State)) -> Vec<(String, String)> {
    let issuer = FakeIssuer::start().await;
    let fake = authored();
    let gateway = &FakeGateway::over(&fake);
    lore_users(&mut gateway.state.lock().unwrap());
    let (app, session, _) = signed_in_over(&issuer, &fake, gateway, SCAN_BOUND).await;
    let mut pages = Vec::new();
    for path in authored_pages() {
        let before = users_calls(gateway).len();
        let (status, body) = page(&app, &path, &session).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        let calls = users_calls(gateway);
        assert_eq!(calls.len(), before + 1, "{path}: one lorehub.users call per page");
        let call = calls.last().unwrap();
        assert_eq!(
            call.body,
            serde_json::json!({ "ids": [MARTA] }),
            "{path}: the distinct ids of the page"
        );
        assert!(
            call.bearer.as_deref().is_some_and(|b| b.starts_with("Bearer ")),
            "{path}: the session's token"
        );
        pages.push((path, body));
    }
    pages
}

#[tokio::test]
async fn every_page_naming_a_revisions_author_shows_the_handle_lore_users_answers() {
    let named = |state: &mut crate::fake_gateway::State| {
        state.users = vec![serde_json::json!({ "id": MARTA, "handle": MARTA_HANDLE, "display_name": "Marta" })];
    };
    for (path, body) in open_authored(named).await {
        assert!(body.contains(MARTA_HANDLE), "{path}: {body}");
        assert!(!body.contains(&MARTA[..8]), "{path}: no id once named: {body}");
    }
}

#[tokio::test]
async fn an_author_lore_users_leaves_out_or_a_failed_call_shows_unknown_user_never_the_id() {
    let left_out = |_: &mut crate::fake_gateway::State| {};
    let failing = |state: &mut crate::fake_gateway::State| {
        state.users_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    };
    let setups: [(&dyn Fn(&mut crate::fake_gateway::State), bool); 2] = [(&left_out, false), (&failing, true)];
    for (setup, partial) in setups {
        for (path, body) in open_authored(setup).await {
            assert!(body.contains(crate::views::UNKNOWN_USER), "{path}: {body}");
            assert!(
                !body.contains(&MARTA[..8]) && !body.contains(MARTA_HANDLE),
                "{path}: {body}"
            );
            assert_eq!(
                body.contains(STALE),
                partial,
                "only a failed lorehub.users call is partial: {path}: {body}"
            );
        }
    }
}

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

/// The stale banner's text.
pub(crate) const STALE: &str = "Some of this page could not be read, so it may be incomplete or out of date.";

/// The stale banner's Retry back to `path` (plain query pairs, nothing to decode): a GET form to its path with one
/// hidden input per pair, as minijinja escapes them.
pub(crate) fn retry_button(path: &str) -> String {
    let (action, query) = path.split_once('?').unwrap_or((path, ""));
    let inputs: String = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            format!(
                r#"<input type="hidden" name="{name}" value="{}">"#,
                value.replace('/', "&#x2f;")
            )
        })
        .collect();
    let action = action.replace('/', "&#x2f;");
    format!(
        r#"<form method="get" action="{action}">{inputs}<button class="btn sm" type="submit">Retry</button></form>"#
    )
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
    let fails: [(&str, fn(&serde_json::Value) -> bool); 2] = [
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

/// `lore` with `main` and `feat/x` (at `feature-tip`), a root of `docs` and the binary `hero.psd`, `docs` holding
/// `b.txt`; RevisionInfo knows only `old`, rev 5.
pub(super) fn pinnable() -> FakeLore {
    let fake = rooted(
        lore(vec![node("docs/b.txt", 0)]),
        vec![typed("docs", NodeType::Directory, 0), node("hero.psd", 0)],
    );
    let mut state = fake.state.lock().unwrap();
    let feature = Branch {
        id: Bytes::from_static(b"feature-id"),
        name: "feat/x".to_string(),
        latest: sig("feature-tip"),
        ..Default::default()
    };
    state.branches.push(feature);
    let old = Revision {
        signature: sig("old"),
        number: 5,
        ..Default::default()
    };
    state.revisions.insert(sig("old").to_vec(), old);
    let blob = Fragment {
        flags: 0,
        size_payload: 3,
        size_content: 3,
    };
    state.blobs.insert(vec![7; 32], (blob, vec![0xff, 0xfe, 0x00]));
    drop(state);
    fake
}

/// `lore` whose default branch `main` has nothing pushed beside `feat/x`, pushed to `feature-tip` (rev 3).
fn pushed_beside_an_unpushed_default() -> FakeLore {
    let fake = pinnable();
    {
        let mut state = fake.state.lock().unwrap();
        state.branches[0].latest = Bytes::from_static(&[0; 32]);
        let tip = Revision {
            signature: sig("feature-tip"),
            number: 3,
            ..Default::default()
        };
        state.revisions.insert(sig("feature-tip").to_vec(), tip);
    }
    fake
}

/// The `href`s of `body` that lead to the History tab.
fn history_hrefs(body: &str) -> Vec<String> {
    let hrefs = body.split("href=\"").skip(1).filter_map(|rest| rest.split_once('"'));
    hrefs
        .map(|(href, _)| href.to_string())
        .filter(|href| href.contains("/history"))
        .collect()
}

/// The paths of the gateway calls `gateway` took that are neither the shell's counts nor the bell's inbox read, which
/// every signed-in page, a Not found one too, makes.
fn page_gateway_calls(gateway: &FakeGateway) -> Vec<String> {
    let page = gateway
        .calls()
        .into_iter()
        .filter(|call| !call.is_shell_call(USER_ID) && call.path != "/notifications/list");
    page.map(|call| call.path).collect()
}

/// The revisions every tree request of `fake` named.
fn tree_revisions(fake: &FakeLore) -> Vec<Option<TreeAt>> {
    fake.state
        .lock()
        .unwrap()
        .trees
        .iter()
        .map(|tree| tree.query.clone())
        .collect()
}

/// The `lorehub.locks` reads of repository REPO `gateway` took.
fn repository_lock_reads(gateway: &FakeGateway) -> usize {
    let path = format!("/lorehub/repositories/{REPO}/locks/list");
    gateway.calls().iter().filter(|call| call.path == path).count()
}

#[tokio::test]
async fn a_files_page_pinned_by_rev_reads_that_revision_keeps_it_on_every_link_and_shows_no_lock() {
    let issuer = FakeIssuer::start().await;
    let fake = pinnable();
    let gateway = FakeGateway::over(&fake);
    let (app, cookie, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    let r = format!("/r/{REPO}");
    let on = format!("?rev={}", hex(b"old"));
    let pages = [
        (
            String::new(),
            vec![format!("{r}/tree/docs{on}"), format!("{r}/blob/hero.psd{on}")],
        ),
        (
            "/tree/docs".to_string(),
            vec![format!("{r}/blob/docs/b.txt{on}"), format!("{r}{on}")],
        ),
        ("/blob/hero.psd".to_string(), vec![format!("{r}{on}")]),
    ];
    for (route, links) in pages {
        let (status, body) = page(&app, &format!("{r}{route}{on}"), &cookie).await;
        assert_eq!(status, StatusCode::OK, "{route}: {body}");
        let body = super::branch_tests::unescaped(&body);
        assert!(
            body.contains(r#"<span class="k">Revision</span>rev:5"#),
            "{route}: {body}"
        );
        for href in links {
            assert!(body.contains(&format!("href=\"{href}\"")), "{route} {href}: {body}");
        }
        // The switcher links back to each branch's head of the same page, the pin dropped.
        assert!(
            body.contains(&format!("href=\"{r}{route}\" aria-current=\"page\">main<")),
            "{route}: {body}"
        );
        assert!(
            body.contains(&format!("href=\"{r}{route}?branch=feat%2Fx\">feat/x<")),
            "{route}: {body}"
        );
        // History reads a branch, not a revision: its links drop the pin.
        let history = history_hrefs(&body);
        assert!(
            history.contains(&format!("{r}/history")),
            "the History tab: {history:?}"
        );
        assert!(
            history.iter().all(|href| !href.contains("rev=")),
            "{route}: {history:?}"
        );
    }
    for (route, path) in [("/tree/docs", "docs"), ("/blob/hero.psd", "hero.psd")] {
        let (_, body) = page(&app, &format!("{r}{route}{on}"), &cookie).await;
        let history = history_hrefs(&super::branch_tests::unescaped(&body));
        assert!(
            history.contains(&format!("{r}/history?path={path}")),
            "{route}: {history:?}"
        );
    }
    let asked = tree_revisions(&fake);
    assert!(
        !asked.is_empty() && asked.iter().all(|q| *q == Some(TreeAt::Signature(sig("old")))),
        "{asked:?}"
    );

    let (_, pinned) = page(&app, &format!("{r}/blob/hero.psd{on}"), &cookie).await;
    assert!(
        !pinned.contains("lockbox") && pinned.contains("Photoshop image · binary, not diffable as text"),
        "{pinned}"
    );
    assert!(
        !pinned.contains("/locks/lock") && !pinned.contains("/locks/release"),
        "{pinned}"
    );
    let queries = || fake.seen().iter().filter(|seen| seen.method == "Query").count();
    assert_eq!(
        (repository_lock_reads(&gateway), queries()),
        (0, 0),
        "a pinned page reads no lock"
    );
    let (_, head) = page(&app, &format!("{r}/blob/hero.psd"), &cookie).await;
    assert!(
        head.contains("lockbox") && head.contains(r#"<span class="k">Branch</span>main"#),
        "{head}"
    );
    assert_eq!(
        (repository_lock_reads(&gateway), queries()),
        (0, 1),
        "the branch head's page reads its lock from Query"
    );
}

#[tokio::test]
async fn a_rev_reads_its_revision_even_where_the_default_branch_is_unpushed() {
    let issuer = FakeIssuer::start().await;
    let fake = pushed_beside_an_unpushed_default();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let (status, body) = page(&app, &r, &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("Quick start") && tree_revisions(&fake).is_empty(),
        "the unpushed head is the quick start: {body}"
    );
    let on = format!("?rev={}", hex(b"feature-tip"));
    let (status, body) = page(&app, &format!("{r}{on}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = super::branch_tests::unescaped(&body);
    assert!(
        !body.contains("Quick start"),
        "a pinned page is the revision's Files page: {body}"
    );
    assert!(body.contains(r#"<span class="k">Revision</span>rev:3"#), "{body}");
    assert!(body.contains(&format!("href=\"{r}/tree/docs{on}\"")), "{body}");
    let asked = tree_revisions(&fake);
    assert!(
        !asked.is_empty() && asked.iter().all(|q| *q == Some(TreeAt::Signature(sig("feature-tip")))),
        "{asked:?}"
    );
}

#[tokio::test]
async fn with_both_rev_and_branch_the_page_reads_the_revision_and_its_links_name_the_branch() {
    let issuer = FakeIssuer::start().await;
    let fake = pinnable();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let rev = hex(b"old");
    let both = format!("?rev={rev}&branch=feat%2Fx");
    for query in [both.clone(), format!("?branch=feat%2Fx&rev={rev}")] {
        let (status, body) = page(&app, &format!("{r}/tree/docs{query}"), &session).await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        let body = super::branch_tests::unescaped(&body);
        assert!(
            body.contains(r#"<span class="k">Revision</span>rev:5"#),
            "{query}: {body}"
        );
        assert!(
            body.contains(&format!("href=\"{r}/blob/docs/b.txt{both}\"")),
            "{query}: {body}"
        );
        assert!(
            body.contains(&format!(
                "href=\"{r}/tree/docs?branch=feat%2Fx\" aria-current=\"page\">feat/x<"
            )),
            "{query}: {body}"
        );
        let history = history_hrefs(&body);
        let kept = [
            format!("{r}/history?branch=feat%2Fx"),
            format!("{r}/history?path=docs&branch=feat%2Fx"),
        ];
        assert!(
            kept.iter().all(|href| history.contains(href)),
            "History keeps the branch, not the pin: {history:?}"
        );
        assert!(
            history.iter().all(|href| !href.contains("rev=")),
            "{query}: {history:?}"
        );
    }
    let asked = tree_revisions(&fake);
    assert!(
        !asked.is_empty() && asked.iter().all(|q| *q == Some(TreeAt::Signature(sig("old")))),
        "{asked:?}"
    );
}

#[tokio::test]
async fn an_unknown_or_malformed_rev_is_not_found_before_any_tree_or_content_read() {
    let issuer = FakeIssuer::start().await;
    let fake = pinnable();
    let gateway = FakeGateway::over(&fake);
    let (app, session, _) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    let r = format!("/r/{REPO}");
    let unknown = format!("?rev={}", hex(b"gone"));
    for route in ["", "/tree/docs", "/blob/hero.psd"] {
        let (status, body) = page(&app, &format!("{r}{route}{unknown}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {body}");
    }
    assert!(
        methods(&fake).contains(&"RevisionInfo"),
        "an unknown revision is asked for"
    );
    let asked = fake.seen().len();
    let gateway_asked = page_gateway_calls(&gateway);
    let zeroed = format!("?rev={}", "00".repeat(32));
    for query in ["?rev=zz", "?rev=abc", zeroed.as_str()] {
        let (status, body) = page(&app, &format!("{r}/blob/hero.psd{query}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{query}: {body}");
    }
    let after: Vec<_> = methods(&fake).into_iter().skip(asked).collect();
    assert!(after.is_empty(), "a malformed rev asks Lore nothing: {after:?}");
    let gateway_after = page_gateway_calls(&gateway);
    assert_eq!(
        gateway_after[gateway_asked.len()..],
        [] as [String; 0],
        "a malformed rev asks the gateway nothing past the shell"
    );
    assert!(
        tree_revisions(&fake).is_empty(),
        "no tree is read for a rev that is not the repository's"
    );
}

#[tokio::test]
async fn history_rows_and_the_revision_page_link_the_files_tab_pinned_to_their_revision() {
    let issuer = FakeIssuer::start().await;
    let fake = forked();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let m1 = hex(&sig("m1"));
    let (status, body) = page(&app, &format!("{r}/history"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = super::branch_tests::unescaped(&body);
    assert!(
        body.contains(&format!("href=\"{r}?rev={m1}\">Browse files</a>")),
        "{body}"
    );
    // A row of a named branch's history keeps that branch for the pinned page's links back.
    let (app, session) = portal(&issuer, &super::branch_tests::feature_history()).await;
    let (status, body) = page(&app, &format!("{r}/history?branch=feat%2Fa%26b"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = super::branch_tests::unescaped(&body);
    let f31 = hex(&sig("f31"));
    assert!(
        body.contains(&format!("href=\"{r}?rev={f31}&branch=feat%2Fa%26b\">Browse files</a>")),
        "{body}"
    );
    let (status, body) = page(&app, &format!("{r}/rev/{m1}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = super::branch_tests::unescaped(&body);
    assert!(
        body.contains(&format!("href=\"{r}?rev={m1}\">Browse files at this revision</a>")),
        "{body}"
    );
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
