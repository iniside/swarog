//! The shared browse test fixtures (module `browse_pages::tests`): fake loreserver states, a signed-in portal, page reads.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::model::v1::{Address, Branch, BranchPoint, Fragment, Repository, RevisionIdentifier};
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{NodeType, Revision, RevisionTreeResponse, TreeNode, TreeRevision};
use lore_wire::urc::model::Revision as ListedRevision;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, REPO_DENIED, USER_ID};
use crate::lore::fake_lore::{put, FakeLore};
use crate::lore::SCAN_BOUND;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

pub(crate) const REPO: &str = "0123456789abcdef0123456789abcdef";

pub(crate) fn node(path: &str, link_repository_index: u32) -> RevisionTreeResponse {
    node_of(path, [7; 32], link_repository_index)
}

/// A file node at `path` whose content is `content`, stored in `fake` as one fragment under its real hash.
pub(crate) fn stored(fake: &FakeLore, path: &str, content: &[u8]) -> RevisionTreeResponse {
    let hash = *blake3::hash(content).as_bytes();
    put(fake, hash, 0, content.to_vec(), content.len() as u64);
    node_of(path, hash, 0)
}

/// A file node at `path` whose content has `hash`.
pub(crate) fn node_of(path: &str, hash: [u8; 32], link_repository_index: u32) -> RevisionTreeResponse {
    let node = TreeNode {
        path: path.to_string(),
        node_type: NodeType::File as i32,
        address: Some(Address {
            hash: Bytes::copy_from_slice(&hash),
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
pub(crate) fn typed(path: &str, node_type: NodeType, link_repository_index: u32) -> RevisionTreeResponse {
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
pub(crate) fn rooted(fake: FakeLore, root: Vec<RevisionTreeResponse>) -> FakeLore {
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
    // The revision `main`'s tip names, which the root page's About panel walks from.
    let tip = ListedRevision {
        id: Bytes::from_static(&[1; 32]),
        number: 1,
        ..Default::default()
    };
    state.graph.insert(vec![1; 32], tip);
    state.tree = tree;
    drop(state);
    fake
}

/// The portal over `issuer` and `fake`, and the cookie of a session signed in there.
pub(crate) async fn portal(issuer: &FakeIssuer, fake: &FakeLore) -> (Router, String) {
    portal_scanning(issuer, fake, SCAN_BOUND).await
}

/// [`portal`] whose lookups past a cut read at most `scan_bound` messages of a level.
pub(crate) async fn portal_scanning(issuer: &FakeIssuer, fake: &FakeLore, scan_bound: usize) -> (Router, String) {
    let (app, id, _) = signed_in(issuer, fake, scan_bound).await;
    (app, id)
}

/// [`portal_scanning`], and the signed-in session.
pub(crate) async fn signed_in(
    issuer: &FakeIssuer,
    fake: &FakeLore,
    scan_bound: usize,
) -> (Router, String, Arc<Session>) {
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
    tuned(issuer, fake, gateway, |portal| portal.lore.scan_bound = scan_bound).await
}

/// [`signed_in_over`] with `tune` applied to the portal before it serves.
pub(crate) async fn tuned(
    issuer: &FakeIssuer,
    fake: &FakeLore,
    gateway: &FakeGateway,
    tune: impl FnOnce(&mut Portal),
) -> (Router, String, Arc<Session>) {
    let addr = fake.serve(None).await;
    let gateway = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gateway}"));
    let mut portal = Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    tune(&mut portal);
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

pub(crate) async fn get(app: &Router, path: &str, session: &str) -> Response {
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

/// Where `path` redirects to; panics unless it answers 303 See Other.
pub(crate) async fn redirect(app: &Router, path: &str, session: &str) -> String {
    let response = get(app, path, session).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
    response.headers()[header::LOCATION].to_str().unwrap().to_string()
}

/// `lore` with a `main` of two revisions, m0 and m1, and `feature` forked from main at m1 with no
/// revision of its own; RevisionInfo knows m0, m1 and f9, a revision of another branch.
pub(crate) fn forked() -> FakeLore {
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

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A user id lore attributes revisions to; a page without its name shows "unknown user", never any of it.
pub(crate) const MARTA: &str = "4f1c2a9e-0000-4000-8000-00000000marta";
pub(crate) const MARTA_HANDLE: &str = "Marta#4242";

/// [`forked`] with every revision authored by `MARTA` and a root level of `guide.md`, last changed by m1.
pub(crate) fn authored() -> FakeLore {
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

/// `lore` with `main` and `feat/x` (at `feature-tip`), a root of `docs` and the binary `hero.psd`, `docs` holding
/// `b.txt`; RevisionInfo knows only `old`, rev 5.
pub(crate) fn pinnable() -> FakeLore {
    let fake = lore(vec![node("docs/b.txt", 0)]);
    let hero = stored(&fake, "hero.psd", &[0xff, 0xfe, 0x00]);
    let fake = rooted(fake, vec![typed("docs", NodeType::Directory, 0), hero]);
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
    drop(state);
    fake
}

/// The methods of the calls `fake` took, in order.
pub(crate) fn methods(fake: &FakeLore) -> Vec<&'static str> {
    fake.seen().into_iter().map(|seen| seen.method).collect()
}

/// Public, not in the user's list: the user's exchange for it is `access_denied`.
pub(crate) const PUBLIC_ONLY: &str = REPO_DENIED;

/// Public, and in the signed-in user's list.
pub(crate) const SHARED: &str = "0123456789abcdef0123456789abcdef";

pub(crate) fn repository(hex: &str, name: &str) -> Repository {
    let id: Vec<u8> = (0..16)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    let default_branch_name = "main".to_string();
    Repository {
        id: Bytes::from(id),
        name: name.to_string(),
        default_branch_name,
        ..Default::default()
    }
}

/// The portal over `issuer` and `fake`, with the anonymous client when `anonymous`, the cookie of
/// a session signed in there, and the gateway over `fake`.
pub(crate) async fn anonymous_portal(
    issuer: &FakeIssuer,
    fake: &FakeLore,
    anonymous: bool,
) -> (Router, Arc<Portal>, String, FakeGateway) {
    anonymous_tuned(issuer, fake, anonymous, |_| {}).await
}

/// [`anonymous_portal`] with `tune` applied to the portal before it serves.
pub(crate) async fn anonymous_tuned(
    issuer: &FakeIssuer,
    fake: &FakeLore,
    anonymous: bool,
    tune: impl FnOnce(&mut Portal),
) -> (Router, Arc<Portal>, String, FakeGateway) {
    issuer.set_public(&[SHARED, PUBLIC_ONLY]);
    let addr = fake.serve(None).await;
    let fake_gateway = FakeGateway::over(fake);
    let gateway = fake_gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gateway}"));
    if anonymous {
        vars.insert(config::PUBLIC_CLIENT_ID, PUBLIC_CLIENT_ID.to_string());
        vars.insert(config::PUBLIC_CLIENT_SECRET, PUBLIC_CLIENT_SECRET.to_string());
    }
    let mut portal = Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    tune(&mut portal);
    let portal = Arc::new(portal);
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
    let app = router(portal.clone()).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    (app, portal, id, fake_gateway)
}

pub(crate) async fn anonymous_get(app: &Router, path: &str, session: Option<&str>) -> Response {
    let mut request = Request::get(path);
    if let Some(session) = session {
        request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={session}"));
    }
    app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
}

pub(crate) async fn anonymous_page(app: &Router, path: &str, session: Option<&str>) -> (StatusCode, String) {
    let response = anonymous_get(app, path, session).await;
    let status = response.status();
    let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// The account-name calls (`lorehub.users` and `lorehub.publicUsers`) the gateway took.
pub(crate) fn name_reads(gateway: &FakeGateway) -> Vec<Call> {
    let calls = gateway.calls().into_iter();
    calls.filter(|c| c.path.ends_with("/users")).collect()
}

/// The calls after the first `before` of [`name_reads`] are one `lorehub.publicUsers` call on `repository` for `id`
/// alone, with the portal's API key and no bearer.
pub(crate) fn assert_public_names(gateway: &FakeGateway, repository: &str, before: usize, id: &str, page: &str) {
    let calls = name_reads(gateway).split_off(before);
    assert_eq!(calls.len(), 1, "{page}: one name read: {calls:?}");
    let call = &calls[0];
    assert_eq!(
        call.path,
        format!("/lorehub/public/repositories/{repository}/users"),
        "{page}"
    );
    assert_eq!(call.bearer, None, "{page}");
    assert_eq!(
        call.api_key.as_ref(),
        crate::tests::complete().get(&config::API_KEY),
        "{page}"
    );
    assert_eq!(call.body, serde_json::json!({ "ids": [id] }), "{page}");
}

/// [`authored`] in this file's lists, the user's own (`SHARED`) and the public (`SHARED`, `PUBLIC_ONLY`), with a
/// branch `topic` forked from `main` at m0, its head m1.
pub(crate) fn authored_public() -> FakeLore {
    let fake = authored();
    let mut state = fake.state.lock().unwrap();
    state.repositories = vec![repository(SHARED, "shared-game")];
    state.public = vec![
        repository(SHARED, "shared-game"),
        repository(PUBLIC_ONLY, "public-demo"),
    ];
    state.branches.push(Branch {
        id: Bytes::from_static(b"topic-id"),
        name: "topic".to_string(),
        latest: sig("m1"),
        stack: vec![lore_wire::lore::model::v1::BranchPoint {
            branch_id: Bytes::from_static(b"main-id"),
            revision_signature: sig("m0"),
        }],
        ..Default::default()
    });
    drop(state);
    fake
}
