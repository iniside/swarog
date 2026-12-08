//! The browse routes end to end over the fake issuer and the fake loreserver: a path that is not
//! clean, a repository the user may not read, a path under a link mount, and a file past the cut of
//! its folder's level.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::model::v1::{Address, Branch, Repository};
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{NodeType, RevisionTreeResponse, TreeNode};
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use super::clean;
use crate::auth::Timeouts;
use crate::config;
use crate::fake_issuer::{FakeIssuer, HANDLE};
use crate::lore::fake_lore::FakeLore;
use crate::lore::LISTING_CAP;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";

fn node(path: &str, link_repository_index: u32) -> RevisionTreeResponse {
    let node = TreeNode {
        path: path.to_string(),
        node_type: NodeType::File as i32,
        address: Some(Address { hash: Bytes::from_static(&[7; 32]), context: Bytes::new() }),
        link_repository_index,
        ..Default::default()
    };
    RevisionTreeResponse { payload: Some(Payload::Node(node)) }
}

/// A fake loreserver holding repository `REPO` with branch `main`, whose tree stream is `tree`.
fn lore(tree: Vec<RevisionTreeResponse>) -> FakeLore {
    let fake = FakeLore::default();
    let mut state = fake.state.lock().unwrap();
    let id: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&REPO[i * 2..i * 2 + 2], 16).unwrap()).collect();
    state.repositories = vec![Repository {
        id: Bytes::from(id),
        name: "game".to_string(),
        default_branch_name: "main".to_string(),
        ..Default::default()
    }];
    let main = Branch { id: Bytes::from_static(b"main-id"), name: "main".to_string(), ..Default::default() };
    state.branches = vec![main];
    state.tree = tree;
    drop(state);
    fake
}

/// The portal over `issuer` and `fake`, and the cookie of a session signed in there.
async fn portal(issuer: &FakeIssuer, fake: &FakeLore) -> (Router, String) {
    let addr = fake.serve(None).await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login { access_token: issuer.mint_login(), refresh_token: None, expires };
    let id = random_token();
    portal.sessions.insert(id.clone(), Session::new(HANDLE.to_string(), login), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    (app, id)
}

async fn get(app: &Router, path: &str, session: &str) -> Response {
    let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={session}"));
    app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
}

/// The status and body of `path`.
async fn page(app: &Router, path: &str, session: &str) -> (StatusCode, String) {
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
    for bad in ["", "/", "..", ".", "a/../b", "a/./b", "../a", "a//b", "/a", "a/\u{1}b", "a\tb", "a/\u{7f}"] {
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
    for path in ["blob/a/%2e%2e/b.txt", "blob/a/%2E%2E", "tree/%2e%2e", "blob/a/%2e/b.txt", "blob/a%2F%2Fb"] {
        let (status, body) = page(&app, &format!("/r/{REPO}/{path}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(body.contains("Not found"), "{path}: {body}");
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
}

#[tokio::test]
async fn a_repository_not_in_the_users_list_is_not_found_and_never_opened() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("a.txt", 0)]);
    let (app, session) = portal(&issuer, &fake).await;
    for path in [format!("/r/{OTHER}"), format!("/r/{OTHER}/blob/a.txt"), format!("/r/{OTHER}/tree/docs")] {
        let (status, body) = page(&app, &path, &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(body.contains("Not found"), "{path}: {body}");
    }
    assert_eq!(issuer.exchanges(), 0, "no token is exchanged for a repository the user may not read");
    assert!(methods(&fake).iter().all(|m| *m == "RepositoryList"), "{:?}", fake.seen());
}

#[tokio::test]
async fn a_file_or_folder_under_a_link_mount_is_not_found_and_its_content_never_read() {
    let issuer = FakeIssuer::start().await;
    // What loreserver streams below a link mount: the linked repository's nodes.
    let fake = lore(vec![node("Engine/a.txt", 1)]);
    let (app, session) = portal(&issuer, &fake).await;
    for path in ["blob/Engine/a.txt", "tree/Engine"] {
        let (status, body) = page(&app, &format!("/r/{REPO}/{path}"), &session).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert!(body.contains("Not found"), "{path}: {body}");
    }
    assert!(methods(&fake).contains(&"RevisionTree"), "{:?}", fake.seen());
    assert!(!methods(&fake).contains(&"Get"), "no content of a linked repository is read: {:?}", fake.seen());
}

#[tokio::test]
async fn a_file_past_the_cut_of_its_folder_says_so_and_a_missing_file_of_a_whole_folder_is_not_found() {
    let issuer = FakeIssuer::start().await;
    let mut cut: Vec<_> = (0..LISTING_CAP).map(|i| node(&format!("big/f{i:04}.txt"), 0)).collect();
    cut.push(node("big/past.txt", 0));
    let fake = lore(cut);
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/big/past.txt"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("Not in the first 1,000 entries") && !body.contains(">Not found<"), "{body}");
    assert!(!methods(&fake).contains(&"Get"), "{:?}", fake.seen());

    let fake = lore(vec![node("small/a.txt", 0)]);
    let (app, session) = portal(&issuer, &fake).await;
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/small/gone.txt"), &session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains(">Not found<") && !body.contains("first 1,000"), "{body}");
}
