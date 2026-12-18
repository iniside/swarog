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
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::lore::SCAN_BOUND;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

pub(crate) const REPO: &str = "0123456789abcdef0123456789abcdef";

pub(crate) fn node(path: &str, link_repository_index: u32) -> RevisionTreeResponse {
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

/// The methods of the calls `fake` took, in order.
pub(crate) fn methods(fake: &FakeLore) -> Vec<&'static str> {
    fake.seen().into_iter().map(|seen| seen.method).collect()
}
