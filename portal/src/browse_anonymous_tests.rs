//! Anonymous browsing end to end over the fake issuer and the fake loreserver: the merged list, a
//! public repository read with the anonymous token, a private one not found, the signed-in fallback,
//! the browse pages behind `/login` when no anonymous client is configured, a failing anonymous
//! client under a signed-in user and under a visitor, the anonymous limit and the 60 s life of a
//! cached anonymous token; the file page's lock read with `lorehub.publicLocks` when the page holds the
//! anonymous token.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::model::v1::{Address, Branch, Fragment, Repository};
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{NodeType, RevisionTreeResponse, TreeNode};
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::public::{self, PUBLIC_TTL};
use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{
    FakeIssuer, Faults, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, REPO_DENIED, REPO_TOKEN_PREFIX, USER_ID,
};
use crate::limiter::LOGIN_BURST;
use crate::lore::browse::merge;
use crate::lore::fake_lore::FakeLore;
use crate::lore::{ListedRepository, Listing, RepositoryId};
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

/// Public, and in the signed-in user's list.
const SHARED: &str = "0123456789abcdef0123456789abcdef";
/// Private: only in the signed-in user's list.
const PRIVATE: &str = "fedcba9876543210fedcba9876543210";
/// Public, not in the user's list: the user's exchange for it is `access_denied`.
const PUBLIC_ONLY: &str = REPO_DENIED;
/// In no list.
const UNKNOWN: &str = "abababababababababababababababab";

fn repository(hex: &str, name: &str) -> Repository {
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

/// The user lists `SHARED` and `PRIVATE`; `lorehub.publicList` lists `SHARED` and `PUBLIC_ONLY`.
fn lore() -> FakeLore {
    let fake = FakeLore::default();
    let mut state = fake.state.lock().unwrap();
    state.repositories = vec![repository(SHARED, "shared-game"), repository(PRIVATE, "private-tools")];
    state.public = vec![
        repository(SHARED, "shared-game"),
        repository(PUBLIC_ONLY, "public-demo"),
    ];
    // A branch with no revision: a repository page answers the empty page and reads no tree.
    let main = Branch {
        id: Bytes::from_static(b"main-id"),
        name: "main".to_string(),
        ..Default::default()
    };
    state.branches = vec![main];
    drop(state);
    fake
}

/// The portal over `issuer` and `fake`, with the anonymous client when `anonymous`, the cookie of
/// a session signed in there, and the gateway over `fake`.
async fn portal(issuer: &FakeIssuer, fake: &FakeLore, anonymous: bool) -> (Router, Arc<Portal>, String, FakeGateway) {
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
    let app = router(portal.clone()).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    (app, portal, id, fake_gateway)
}

async fn get(app: &Router, path: &str, session: Option<&str>) -> Response {
    let mut request = Request::get(path);
    if let Some(session) = session {
        request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={session}"));
    }
    app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
}

async fn page(app: &Router, path: &str, session: Option<&str>) -> (StatusCode, String) {
    let response = get(app, path, session).await;
    let status = response.status();
    let body = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// The bearers of every call of `method` the fake took.
fn bearers(fake: &FakeLore, method: &str) -> Vec<String> {
    fake.seen()
        .into_iter()
        .filter(|s| s.method == method)
        .map(|s| s.bearer.unwrap_or_default())
        .collect()
}

#[tokio::test]
async fn an_anonymous_visitor_lists_only_the_public_repositories() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, gateway) = portal(&issuer, &fake, true).await;
    let (status, body) = page(&app, "/repositories", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("shared-game") && body.contains("public-demo"), "{body}");
    assert!(!body.contains("private-tools"), "{body}");
    assert!(body.contains("<th>Visibility</th>"), "{body}");
    // No user token, no review call: the Open merge requests cell of every row is a dash.
    assert!(
        body.contains(r#"<th style="text-align: right">Open merge requests</th>"#),
        "{body}"
    );
    assert_eq!(
        body.matches(r#"<td style="text-align: right"><span class="dim">—</span></td><td style="text-align: right">"#)
            .count(),
        2,
        "{body}"
    );
    let calls = gateway.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].path, "/lorehub/public/repositories/list");
    assert!(calls[0].api_key.is_some() && calls[0].bearer.is_none(), "{calls:?}");
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
    assert_eq!(issuer.anonymous(), 0, "listing mints no anonymous token");
}

/// Server HTML only: a signed-out topbar has the Sign in link and no Account menu, so boot.js
/// finds no account anchor and must still insert the width switch and theme button.
#[tokio::test]
async fn a_signed_out_page_renders_sign_in_without_an_account_menu_and_boot_js_guards_the_anchor() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, _) = portal(&issuer, &fake, true).await;
    let (status, body) = page(&app, "/repositories", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"<a class="btn primary" href="/login">Sign in</a>"#),
        "{body}"
    );
    assert!(!body.contains(r#"aria-label="Account menu""#), "{body}");
    assert!(crate::assets::BOOT_JS.contains("var anchor = account ? (account.closest(\".acct\") || account) : null;"));
}

#[tokio::test]
async fn an_empty_public_list_lists_nothing_to_a_visitor() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, _) = portal(&issuer, &fake, true).await;
    fake.state.lock().unwrap().public.clear();
    let (status, body) = page(&app, "/repositories", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains("shared-game") && !body.contains("private-tools"),
        "{body}"
    );
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
}

#[tokio::test]
async fn an_anonymous_visitor_reads_a_public_repository_with_the_anonymous_token() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    with_binary_file(&fake);
    let (app, _, _, gateway) = portal(&issuer, &fake, true).await;
    let (status, body) = page(&app, &format!("/r/{SHARED}"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("hero.psd"),
        "the root page lists the pushed tree, past the empty page: {body}"
    );
    assert!(
        !body.contains("pin\" style=\"display: contents\""),
        "a visitor gets no Pin form: {body}"
    );
    assert!(
        pin_reads(&gateway).is_empty(),
        "a visitor's page reads no pins: {:?}",
        gateway.calls()
    );
    let read = bearers(&fake, "BranchList");
    assert!(
        !read.is_empty()
            && read
                .iter()
                .all(|b| b.starts_with(&format!("Bearer {REPO_TOKEN_PREFIX}{SHARED}-")))
    );
    assert_eq!(issuer.exchanges(), 0);
}

/// The fake loreserver's default branch holding the binary `hero.psd`.
fn with_binary_file(fake: &FakeLore) {
    {
        let mut state = fake.state.lock().unwrap();
        state.branches[0].latest = Bytes::from_static(&[1; 32]);
        let address = Some(Address {
            hash: Bytes::from_static(&[7; 32]),
            context: Bytes::new(),
        });
        let node = TreeNode {
            path: "hero.psd".to_string(),
            node_type: NodeType::File as i32,
            address,
            ..Default::default()
        };
        state.tree = vec![RevisionTreeResponse {
            payload: Some(Payload::Node(node)),
        }];
        let blob = Fragment {
            flags: 0,
            size_payload: 3,
            size_content: 3,
        };
        state.blobs.insert(vec![7; 32], (blob, vec![0xff, 0xfe, 0x00]));
    }
}

/// `hero.psd` locked in `repository` by `user-9`.
fn hero_lock(repository: &str) -> serde_json::Value {
    serde_json::json!({
        "repository": repository,
        "repository_name": "shared",
        "branch": "main",
        "path": "hero.psd",
        "owner_id": "user-9",
        "owner_handle": "marta.k",
        "locked_at": null,
        "stale": false,
    })
}

/// The pin reads (`lorehub.pinned`) the gateway took.
fn pin_reads(gateway: &FakeGateway) -> Vec<Call> {
    gateway
        .calls()
        .into_iter()
        .filter(|c| c.path == "/lorehub/pins/list")
        .collect()
}

/// The lock reads the gateway took, each as (path, bearer).
fn lock_reads(gateway: &FakeGateway) -> Vec<(String, Option<String>)> {
    let calls = gateway.calls().into_iter().filter(|c| c.path.ends_with("/locks/list"));
    calls.map(|c| (c.path, c.bearer)).collect()
}

#[tokio::test]
async fn without_query_an_anonymous_file_page_reads_its_lock_through_lore_public_locks() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    with_binary_file(&fake);
    fake.state.lock().unwrap().refuse_method = Some(("Query", tonic::Code::Unavailable));
    let (app, _, _, gateway) = portal(&issuer, &fake, true).await;
    gateway.state.lock().unwrap().locks = vec![hero_lock(SHARED)];
    let (status, body) = page(&app, &format!("/r/{SHARED}/blob/hero.psd"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Locked by marta.k"), "{body}");
    assert_eq!(
        lock_reads(&gateway),
        [(format!("/lorehub/public/repositories/{SHARED}/locks/list"), None)]
    );
}

#[tokio::test]
async fn without_query_a_signed_in_file_page_opened_with_the_anonymous_token_reads_its_lock_through_lore_public_locks()
{
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    with_binary_file(&fake);
    fake.state.lock().unwrap().refuse_method = Some(("Query", tonic::Code::Unavailable));
    let (app, _, session, gateway) = portal(&issuer, &fake, true).await;
    gateway.state.lock().unwrap().locks = vec![hero_lock(PUBLIC_ONLY)];
    let (status, body) = page(&app, &format!("/r/{PUBLIC_ONLY}/blob/hero.psd"), Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Locked by marta.k"), "{body}");
    assert_eq!(
        lock_reads(&gateway),
        [(format!("/lorehub/public/repositories/{PUBLIC_ONLY}/locks/list"), None)]
    );

    // A repository the user holds is opened with the user's own token, so its lock is lorehub.locks'.
    let (status, _) = page(&app, &format!("/r/{PRIVATE}/blob/hero.psd"), Some(&session)).await;
    assert_eq!(status, StatusCode::OK);
    let reads = lock_reads(&gateway);
    let bearer = reads
        .get(1)
        .and_then(|(_, bearer)| bearer.clone())
        .filter(|b| b.starts_with("Bearer "));
    assert!(bearer.is_some(), "{reads:?}");
    assert_eq!(
        reads,
        [
            (format!("/lorehub/public/repositories/{PUBLIC_ONLY}/locks/list"), None),
            (format!("/lorehub/repositories/{PRIVATE}/locks/list"), bearer),
        ]
    );
}

#[tokio::test]
async fn an_anonymous_file_page_offers_no_lock_form_and_never_names_a_holder_by_id() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    with_binary_file(&fake);
    let (app, _, _, _) = portal(&issuer, &fake, true).await;
    let route = format!("/r/{SHARED}/blob/hero.psd");
    let (status, body) = page(&app, &route, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("Not locked") && !body.contains("/locks/lock") && !body.contains("read access"),
        "{body}"
    );
    assert!(!body.contains("Lock it before you edit"), "{body}");

    // Query answers another user's lock; the anonymous token reads no `lorehub.users`, so the holder goes unnamed.
    let resource = crate::lore::locks::resource(Bytes::from_static(b"main-id"), "hero.psd");
    let held = lore_wire::urc::lock::Lock {
        resource: Some(resource),
        owner: "user-bob-0123".to_string(),
        locked_at: None,
    };
    fake.state.lock().unwrap().locks = vec![held];
    let (status, body) = page(&app, &route, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("lockbox other") && body.contains("<b>Locked</b>"),
        "{body}"
    );
    assert!(
        !body.contains("Locked by") && !body.contains("user-bob"),
        "no id prefix: {body}"
    );
    assert!(
        !body.contains("/locks/release") && !body.contains("/locks/lock"),
        "{body}"
    );
}

#[tokio::test]
async fn an_anonymous_visitor_gets_one_not_found_page_for_a_private_and_an_unknown_repository() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, _) = portal(&issuer, &fake, true).await;
    let (private_status, private) = page(&app, &format!("/r/{PRIVATE}"), None).await;
    let (unknown_status, unknown) = page(&app, &format!("/r/{UNKNOWN}"), None).await;
    assert_eq!(
        (private_status, unknown_status),
        (StatusCode::NOT_FOUND, StatusCode::NOT_FOUND)
    );
    assert!(private.contains("Not found"), "{private}");
    assert_eq!(private, unknown);
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
}

#[tokio::test]
async fn a_signed_in_user_reads_a_public_repository_they_hold_no_grant_on_with_the_anonymous_token() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    with_binary_file(&fake);
    let (app, _, session, gateway) = portal(&issuer, &fake, true).await;
    let (status, body) = page(&app, &format!("/r/{PUBLIC_ONLY}"), Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("hero.psd"),
        "the root page lists the pushed tree, past the empty page: {body}"
    );
    assert!(
        !body.contains("pin\" style=\"display: contents\""),
        "a page read with the anonymous token has no Pin form: {body}"
    );
    assert!(
        pin_reads(&gateway).is_empty(),
        "a page read with the anonymous token reads no pins: {:?}",
        gateway.calls()
    );
    assert_eq!(issuer.exchanges(), 1, "the user's exchange is tried first");
    let read = bearers(&fake, "BranchList");
    assert!(
        !read.is_empty()
            && read
                .iter()
                .all(|b| b.starts_with(&format!("Bearer {REPO_TOKEN_PREFIX}")))
    );
    // A repository the user holds is read with the user's own token.
    let (status, _) = page(&app, &format!("/r/{PRIVATE}"), Some(&session)).await;
    assert_eq!(status, StatusCode::OK);
    let read = bearers(&fake, "BranchList");
    assert!(!read.last().unwrap().contains("anon-"), "{read:?}");
}

#[tokio::test]
async fn a_signed_in_list_merges_the_public_one_with_one_row_per_repository() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, session, _) = portal(&issuer, &fake, true).await;
    let (status, body) = page(&app, "/repositories", Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body.matches(">shared-game<").count(), 1, "{body}");
    for name in ["shared-game", "private-tools", "public-demo"] {
        assert!(body.contains(name), "{name}: {body}");
    }
}

#[tokio::test]
async fn a_public_only_row_a_signed_in_user_cannot_read_shows_no_open_count() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, session, gateway) = portal(&issuer, &fake, true).await;
    let (status, body) = page(&app, "/repositories", Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The Open merge requests cell of each row, the cell before Locks, by repository name.
    let rows = body.split("<tbody>").nth(1).unwrap().split("</tbody>").next().unwrap();
    let cells: Vec<(bool, String)> = rows
        .split("<tr>")
        .skip(1)
        .map(|row| {
            let cells: Vec<&str> = row.split("<td").collect();
            let cell = cells[cells.len() - 2]
                .split_once('>')
                .unwrap()
                .1
                .split("</td>")
                .next()
                .unwrap();
            (
                row.contains(">public-demo<"),
                cell.replace(r#"<span class="dim">—</span>"#, "—"),
            )
        })
        .collect();
    assert_eq!(cells.len(), 3, "{body}");
    for (public_only, cell) in cells {
        assert_eq!(cell, if public_only { "—" } else { "0" }, "{body}");
    }
    let asked: Vec<_> = gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/review/merge-requests/open-counts"))
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    let mut ids: Vec<&str> = asked[0].body["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect();
    ids.sort();
    let mut expected = [SHARED, PUBLIC_ONLY, PRIVATE];
    expected.sort();
    assert_eq!(ids, expected);
}

#[tokio::test]
async fn a_failing_public_list_leaves_a_signed_in_user_their_own_list_and_repositories() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, session, gateway) = portal(&issuer, &fake, true).await;
    gateway.state.lock().unwrap().public_status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
    let (status, body) = page(&app, "/repositories", Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("shared-game") && body.contains("private-tools"), "{body}");
    assert!(!body.contains("public-demo"), "{body}");
    // The list cannot tell a public repository from a private one: no Visibility column.
    assert!(!body.contains("<th>Visibility</th>"), "{body}");
    assert!(
        body.contains(crate::browse_pages::tests::STALE),
        "the public part left out is partial: {body}"
    );
    let paths: Vec<_> = gateway.calls().into_iter().map(|c| c.path).collect();
    assert!(
        paths.contains(&"/lorehub/public/repositories/list".to_string()),
        "{paths:?}"
    );
    let (status, body) = page(&app, &format!("/r/{PRIVATE}"), Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let read = bearers(&fake, "BranchList");
    assert!(
        !read.is_empty() && read.iter().all(|b| !b.contains("anon-")),
        "{read:?}"
    );
    // A public repository the user holds no grant on is not in the list: not found, as before.
    let (status, _) = page(&app, &format!("/r/{PUBLIC_ONLY}"), Some(&session)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_failing_public_list_gives_an_anonymous_visitor_its_error_page() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, gateway) = portal(&issuer, &fake, true).await;
    // An unavailable gateway is the retry page, as an unavailable loreserver was; any other failure the error page.
    for (answer, shown) in [
        (StatusCode::SERVICE_UNAVAILABLE, StatusCode::SERVICE_UNAVAILABLE),
        (StatusCode::INTERNAL_SERVER_ERROR, StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        gateway.state.lock().unwrap().public_status = Some((answer, String::new()));
        let (status, body) = page(&app, "/repositories", None).await;
        assert_eq!(status, shown, "{body}");
        assert!(!body.contains("shared-game"), "{body}");
    }
    assert!(fake.seen().is_empty(), "{:?}", fake.seen());
}

fn listed(n: u8, public: bool) -> ListedRepository {
    let id = RepositoryId([n; 16]);
    ListedRepository {
        id,
        name: format!("r{n}"),
        description: String::new(),
        default_branch: "main".into(),
        public,
        actions: Vec::new(),
        last_push_at: None,
        last_push_handle: None,
        locks: None,
    }
}

#[test]
fn merge_keeps_one_row_per_id_and_marks_each_public_row() {
    let mut mine = Listing {
        entries: vec![listed(1, false), listed(2, false)],
        cut: false,
    };
    let public = Listing {
        entries: vec![listed(2, false), listed(3, false), listed(3, false)],
        cut: true,
    };
    merge(&mut mine, public);
    let rows: Vec<_> = mine.entries.iter().map(|r| (r.id.0[0], r.public)).collect();
    assert_eq!(rows, [(1, false), (2, true), (3, true)]);
    assert!(mine.cut);
}

#[test]
fn merge_fills_a_lore_list_rows_description_and_default_branch_from_the_public_row() {
    let bare = |n: u8| ListedRepository {
        description: String::new(),
        default_branch: String::new(),
        ..listed(n, false)
    };
    let mut mine = Listing {
        entries: vec![bare(1), bare(2)],
        cut: false,
    };
    let mut described = listed(2, false);
    described.description = "the shared game".into();
    merge(
        &mut mine,
        Listing {
            entries: vec![described],
            cut: false,
        },
    );
    assert_eq!(
        (mine.entries[0].default_branch.as_str(), mine.entries[0].public),
        ("", false)
    );
    let shared = &mine.entries[1];
    assert_eq!(
        (
            shared.description.as_str(),
            shared.default_branch.as_str(),
            shared.public
        ),
        ("the shared game", "main", true)
    );
}

#[test]
fn merge_fills_a_missing_last_push_and_lock_count_from_the_public_row() {
    let mut pushed = listed(1, false);
    pushed.last_push_at = Some("2026-12-01T00:00:00Z".into());
    pushed.last_push_handle = Some("Mine#0001".into());
    let mut mine = Listing {
        entries: vec![pushed, listed(2, false)],
        cut: false,
    };
    let mut public = listed(1, false);
    public.last_push_at = Some("2026-12-09T00:00:00Z".into());
    public.locks = Some(4);
    let mut other = listed(2, false);
    other.last_push_at = Some("2026-12-09T00:00:00Z".into());
    other.last_push_handle = Some("Other#0002".into());
    other.locks = Some(0);
    merge(
        &mut mine,
        Listing {
            entries: vec![public, other],
            cut: false,
        },
    );
    let kept = &mine.entries[0];
    assert_eq!(
        (
            kept.last_push_at.as_deref(),
            kept.last_push_handle.as_deref(),
            kept.locks
        ),
        (Some("2026-12-01T00:00:00Z"), Some("Mine#0001"), Some(4))
    );
    let filled = &mine.entries[1];
    assert_eq!(
        (
            filled.last_push_at.as_deref(),
            filled.last_push_handle.as_deref(),
            filled.locks
        ),
        (Some("2026-12-09T00:00:00Z"), Some("Other#0002"), Some(0))
    );
}

#[tokio::test]
async fn with_no_anonymous_client_a_visitor_without_a_session_goes_to_login() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, _) = portal(&issuer, &fake, false).await;
    for path in ["/".to_string(), "/repositories".to_string(), format!("/r/{SHARED}")] {
        let response = get(&app, &path, None).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        let location = response.headers()[header::LOCATION].to_str().unwrap();
        assert!(location.starts_with("/login?next="), "{path}: {location}");
    }
    assert_eq!(issuer.anonymous(), 0);
    assert!(fake.seen().is_empty());
}

#[tokio::test]
async fn an_anonymous_visitor_over_the_limit_gets_429_and_can_still_sign_in() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, session, _) = portal(&issuer, &fake, true).await;
    for _ in 0..LOGIN_BURST {
        assert_eq!(get(&app, "/repositories", None).await.status(), StatusCode::OK);
    }
    let over = get(&app, "/repositories", None).await;
    assert_eq!(over.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(over.headers()[header::RETRY_AFTER], "1");
    // A session is not limited, and the sign-in limit is its own.
    assert_eq!(
        get(&app, "/repositories", Some(&session)).await.status(),
        StatusCode::OK
    );
    let sign_in = Request::post("/login")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("next=%2F"))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(sign_in).await.unwrap().status(),
        StatusCode::SEE_OTHER
    );
}

#[tokio::test]
async fn an_anonymous_token_lives_at_most_60_seconds_and_never_past_its_expiry() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (_, portal, _, _) = portal(&issuer, &fake, true).await;
    assert_eq!(PUBLIC_TTL, Duration::from_secs(60));
    let now = Instant::now();
    let first = public::repo_token(&portal, SHARED, now).await.unwrap();
    let cached = public::repo_token(&portal, SHARED, now + Duration::from_secs(59))
        .await
        .unwrap();
    assert_eq!((first.as_str(), issuer.anonymous()), (cached.as_str(), 1));
    let fresh = public::repo_token(&portal, SHARED, now + PUBLIC_TTL).await.unwrap();
    assert_ne!(fresh, first);
    assert_eq!(issuer.anonymous(), 2);

    issuer.set_faults(Faults {
        exchange_expires_in: Some(10),
        ..Faults::default()
    });
    let later = now + Duration::from_secs(120);
    let short = public::repo_token(&portal, PUBLIC_ONLY, later).await.unwrap();
    let again = public::repo_token(&portal, PUBLIC_ONLY, later + Duration::from_secs(9))
        .await
        .unwrap();
    assert_eq!(short, again);
    public::repo_token(&portal, PUBLIC_ONLY, later + Duration::from_secs(10))
        .await
        .unwrap();
    assert_eq!(issuer.anonymous(), 4);
    // A refusal is not cached.
    assert!(public::repo_token(&portal, PRIVATE, later).await.is_err());
    assert!(public::repo_token(&portal, PRIVATE, later).await.is_err());
    assert_eq!(issuer.anonymous(), 6);
    assert_eq!(portal.public_tokens.len(), 2);
}

#[tokio::test]
async fn a_visitor_at_home_goes_to_the_repositories_list_and_a_signed_in_user_stays() {
    let issuer = FakeIssuer::start().await;
    let (app, _portal, session, _gateway) = portal(&issuer, &lore(), true).await;
    let response = get(&app, "/", None).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/repositories");
    let (status, body) = page(&app, "/", Some(&session)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("<h1>Home</h1>"), "{body}");
}

#[tokio::test]
async fn an_anonymous_visitor_reads_the_locks_of_a_public_repository_without_a_bearer_or_a_control() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let resource = crate::lore::locks::resource(Bytes::from_static(b"main-id"), "hero.psd");
    fake.state.lock().unwrap().locks = vec![lore_wire::urc::lock::Lock {
        resource: Some(resource),
        owner: "user-9".to_string(),
        locked_at: None,
    }];
    let (app, _, _, gateway) = portal(&issuer, &fake, true).await;
    let mut held = hero_lock(SHARED);
    held["owner_id"] = serde_json::json!("");
    gateway.state.lock().unwrap().locks = vec![held];
    let (status, body) = page(&app, &format!("/r/{SHARED}/locks"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("hero.psd") && body.contains("marta.k"), "{body}");
    assert!(
        !body.contains("/locks/release") && !body.contains("/locks/lock"),
        "{body}"
    );
    assert!(
        !body.contains("(you)") && !body.contains("user-9") && !body.contains("filter=mine"),
        "{body}"
    );
    let reads = lock_reads(&gateway);
    assert!(!reads.is_empty(), "{reads:?}");
    assert!(
        reads.iter().all(
            |(path, bearer)| path == &format!("/lorehub/public/repositories/{SHARED}/locks/list") && bearer.is_none()
        ),
        "{reads:?}"
    );
    // The Mine filter asked for by a visitor is the All page.
    let (status, mine) = page(&app, &format!("/r/{SHARED}/locks?filter=mine"), None).await;
    assert_eq!(status, StatusCode::OK, "{mine}");
    assert!(mine.contains("hero.psd") && !mine.contains("(you)"), "{mine}");
}

#[tokio::test]
async fn an_anonymous_visitor_gets_one_not_found_page_for_the_locks_of_a_private_and_an_unknown_repository() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, gateway) = portal(&issuer, &fake, true).await;
    let (private_status, private) = page(&app, &format!("/r/{PRIVATE}/locks"), None).await;
    let (unknown_status, unknown) = page(&app, &format!("/r/{UNKNOWN}/locks"), None).await;
    assert_eq!(
        (private_status, unknown_status),
        (StatusCode::NOT_FOUND, StatusCode::NOT_FOUND)
    );
    assert!(private.contains("Not found"), "{private}");
    assert_eq!(private, unknown);
    assert!(lock_reads(&gateway).is_empty());
}

#[tokio::test]
async fn the_my_locks_page_and_both_lock_writes_still_redirect_a_visitor_to_login() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, _) = portal(&issuer, &fake, true).await;
    let response = get(&app, "/locks", None).await;
    assert!(response.status().is_redirection(), "{}", response.status());
    assert!(response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .starts_with("/login"));
    for path in [format!("/r/{SHARED}/locks/release"), format!("/r/{SHARED}/locks/lock")] {
        let request = Request::post(&path).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert!(response.status().is_redirection(), "{path}: {}", response.status());
        assert!(
            response.headers()[header::LOCATION]
                .to_str()
                .unwrap()
                .starts_with("/login"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn without_an_anonymous_client_the_locks_page_redirects_a_visitor_to_login() {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    let (app, _, _, _) = portal(&issuer, &fake, false).await;
    let response = get(&app, &format!("/r/{SHARED}/locks"), None).await;
    assert!(response.status().is_redirection(), "{}", response.status());
    assert!(response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .starts_with("/login"));
}
