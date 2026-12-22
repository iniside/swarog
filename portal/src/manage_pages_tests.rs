//! The management routes end to end over the fake issuer, the fake loreserver and the fake gateway:
//! the New repository page and its create, the Settings tab drawn only for a holder of `admin` or
//! `owner` with its members and their add, change and remove, the delete, each POST refused without the session's CSRF token, and each op refusal
//! rendered on its form.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use lore_wire::lore::model::v1::{Branch, Repository};
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{FakeGateway, CREATED_ID};
use crate::fake_issuer::{FakeIssuer, HANDLE, PUBLIC_CLIENT_ID, PUBLIC_CLIENT_SECRET, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::lore::LISTING_CAP;
use crate::reasons::{
    ALREADY_MEMBER, LAST_OWNER, MALFORMED_BRANCH, MALFORMED_DESCRIPTION, MALFORMED_NAME, MAY_NOT_EDIT_DETAILS,
    MAY_NOT_REGISTER, MEMBER_CHANGED, NAME_MISMATCH, NAME_TAKEN, NO_SUCH_BRANCH, PUBLIC_NOT_CONFIGURED,
    PUBLIC_ROLE_MISSING, PUBLIC_ROLE_TOO_BROAD, ROLE_NOT_HELD, SEVERAL_BRANCHES, UNKNOWN_HANDLE, VISIBILITY_CHANGED,
    VISIBILITY_UNCHANGED,
};
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

pub(super) const REPO: &str = "0123456789abcdef0123456789abcdef";

/// A fake loreserver holding repository `REPO`, named `game`, with branch `main`.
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
    state.branches = vec![Branch {
        id: Bytes::from_static(b"main-id"),
        name: "main".to_string(),
        latest: Bytes::from_static(&[1; 32]),
        ..Default::default()
    }];
    drop(state);
    fake
}

pub(super) struct Fixture {
    app: Router,
    cookie: String,
    session: Arc<Session>,
    pub(super) gateway: FakeGateway,
    _issuer: FakeIssuer,
}

/// The portal over the fakes, a session signed in there, and the gateway, whose `lorehub.list`
/// answers `actions` on every repository.
pub(super) async fn fixture(actions: &[&str]) -> Fixture {
    fixture_with(actions, None).await
}

/// [`fixture`]; with `public` given the anonymous client is configured and its list names `REPO`
/// when `public` is true.
pub(super) async fn fixture_with(actions: &[&str], public: Option<bool>) -> Fixture {
    fixture_over(actions, public, |_, _, _| {}).await
}

/// [`fixture_with`], with `prepare` changing the fakes and the portal's variables before it starts.
async fn fixture_over(
    actions: &[&str],
    public: Option<bool>,
    prepare: impl FnOnce(&FakeLore, &FakeIssuer, &mut HashMap<&'static str, String>),
) -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake = lore();
    if public == Some(true) {
        let mut state = fake.state.lock().unwrap();
        state.public = state.repositories.clone();
    }
    issuer.set_public(&[REPO]);
    let addr = fake.serve(None).await;
    let gateway = FakeGateway::over(&fake);
    gateway.state.lock().unwrap().actions = Some(actions.iter().map(|a| a.to_string()).collect());
    let gateway_addr = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{gateway_addr}"));
    if public.is_some() {
        vars.insert(config::PUBLIC_CLIENT_ID, PUBLIC_CLIENT_ID.to_string());
        vars.insert(config::PUBLIC_CLIENT_SECRET, PUBLIC_CLIENT_SECRET.to_string());
    }
    prepare(&fake, &issuer, &mut vars);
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
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    Fixture {
        app,
        cookie,
        session,
        gateway,
        _issuer: issuer,
    }
}

impl Fixture {
    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }

    pub(super) async fn get(&self, path: &str) -> Response {
        let request = Request::get(path).header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::empty()).unwrap()).await
    }

    pub(super) async fn post(&self, path: &str, form: &str) -> Response {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        self.send(request.body(Body::from(form.to_string())).unwrap()).await
    }

    /// `form` with the session's CSRF token in front.
    pub(super) fn signed(&self, form: &str) -> String {
        format!("csrf={}&{form}", self.session.csrf)
    }

    /// The calls the gateway took, `lorehub.list`, `lorehub.publicList`, `lorehub.members` and `review.list` left out.
    fn writes(&self) -> Vec<crate::fake_gateway::Call> {
        let read = |c: &crate::fake_gateway::Call| {
            c.path.ends_with("/repositories/list")
                || c.path.ends_with("/members/list")
                || c.path.ends_with("/merge-requests/list")
                || c.path.ends_with("/rules/get")
        };
        self.gateway.calls().into_iter().filter(|c| !read(c)).collect()
    }

    /// The `lorehub.members` calls the gateway took.
    fn member_lists(&self) -> usize {
        self.gateway
            .calls()
            .iter()
            .filter(|c| c.path.ends_with("/members/list"))
            .count()
    }

    /// Sets `lorehub.members` to the signed-in user as `admin`, `jonas.l` as `creator` and `elena.p`
    /// as `lead`, the caller able to give viewer, developer, lead and admin.
    pub(super) fn members(&self) {
        self.gateway.state.lock().unwrap().members = Some(serde_json::json!({
            "members": [
                { "user": USER_ID, "handle": HANDLE, "role": "admin" },
                { "user": "p-jonas", "handle": "jonas.l", "role": "creator" },
                { "user": "p-elena", "handle": "elena.p", "role": "lead" },
            ],
            "grantable": ["viewer", "developer", "lead", "admin"],
        }));
    }
}

pub(super) async fn body(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// `href` as minijinja escapes it in an attribute.
pub(super) fn escaped(href: &str) -> String {
    href.replace('/', "&#x2f;")
}

pub(super) fn location(response: &Response) -> &str {
    response.headers().get(header::LOCATION).unwrap().to_str().unwrap()
}

#[tokio::test]
async fn the_list_has_the_new_repository_button_and_the_form_posts_the_sessions_csrf_token() {
    let f = fixture(&["read"]).await;
    let list = body(f.get("/repositories").await).await;
    assert!(
        list.contains(r#"<a class="btn primary" href="/new">New repository</a>"#),
        "{list}"
    );

    let response = f.get("/new").await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    assert!(
        page.contains(r#"<form class="form" method="post" action="/new">"#),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"name="csrf" value="{}""#, f.session.csrf)),
        "{page}"
    );
    assert!(
        page.contains("Create repository") && page.contains(r#"value="private" checked"#),
        "{page}"
    );
}

#[tokio::test]
async fn the_new_repository_page_without_a_session_goes_to_sign_in() {
    let f = fixture(&["read"]).await;
    let response = f.send(Request::get("/new").body(Body::empty()).unwrap()).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/login?next=%2Fnew");
}

#[tokio::test]
async fn a_create_without_the_csrf_token_is_refused_and_calls_no_op() {
    let f = fixture(&["read"]).await;
    for form in [
        "name=game2&visibility=private".to_string(),
        "csrf=wrong&name=game2".to_string(),
    ] {
        let response = f.post("/new", &form).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{form}");
    }
    assert!(f.writes().is_empty(), "{:?}", f.writes());
}

#[tokio::test]
async fn a_create_calls_the_op_as_the_user_and_goes_to_the_new_repository() {
    let f = fixture(&["read"]).await;
    let response = f
        .post("/new", &f.signed("name=game2&description=the+second&visibility=public"))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/r/{CREATED_ID}"));
    let writes = f.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].path, "/lorehub/repositories");
    assert_eq!(
        writes[0].body,
        serde_json::json!({ "name": "game2", "description": "the second", "public": true })
    );
    let bearer = f.session.login.lock().await.access_token.clone();
    assert_eq!(writes[0].bearer.as_deref(), Some(format!("Bearer {bearer}").as_str()));
}

#[tokio::test]
async fn each_create_refusal_is_its_banner_on_the_form_with_the_values_sent() {
    let cases = [
        (
            StatusCode::CONFLICT,
            NAME_TAKEN,
            "private",
            r#"A repository named <span class="mono">game2</span> already exists."#,
        ),
        (
            StatusCode::BAD_REQUEST,
            MALFORMED_NAME,
            "public",
            "Name may contain only lowercase letters, digits and dashes.",
        ),
        (
            StatusCode::BAD_REQUEST,
            PUBLIC_NOT_CONFIGURED,
            "public",
            "Public repositories are not available on this server.",
        ),
        (
            StatusCode::BAD_REQUEST,
            MALFORMED_DESCRIPTION,
            "private",
            MALFORMED_DESCRIPTION,
        ),
        (
            StatusCode::FORBIDDEN,
            MAY_NOT_REGISTER,
            "private",
            "You are not allowed to create repositories.",
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "no loreserver",
            "private",
            "Repository creation is unavailable right now. Try again later.",
        ),
    ];
    for (status, reason, visibility, banner) in cases {
        let f = fixture(&["read"]).await;
        f.gateway.state.lock().unwrap().write_status = Some((status, reason.to_string()));
        let response = f
            .post(
                "/new",
                &f.signed(&format!("name=game2&description=keep+me&visibility={visibility}")),
            )
            .await;
        assert_eq!(response.status(), status, "{reason}");
        let page = body(response).await;
        assert!(
            page.contains(&format!(
                r#"<div class="banner err"><div class="grow">{banner}</div></div>"#
            )),
            "{reason}: {page}"
        );
        assert!(
            page.contains(r#"value="game2""#) && page.contains(r#"value="keep me""#),
            "{page}"
        );
        assert!(page.contains(&format!(r#"value="{visibility}" checked"#)), "{page}");
    }
}

#[tokio::test]
async fn a_public_create_left_private_or_unknown_is_the_warning_naming_the_new_repository() {
    let cases = [
        (
            "private",
            "was created but could not be made public. It stays private. Change it in its Settings.",
        ),
        (
            "unknown",
            "was created but its visibility is unknown. Check it in its Settings.",
        ),
    ];
    for (visibility, tail) in cases {
        let f = fixture(&["read"]).await;
        f.gateway.state.lock().unwrap().visibility = Some(visibility);
        let response = f.post("/new", &f.signed("name=game2&visibility=public")).await;
        assert_eq!(response.status(), StatusCode::OK, "{visibility}");
        let page = body(response).await;
        let warning = format!(
            r#"<div class="banner warn"><div class="grow">Repository <span class="mono">game2</span> {tail}</div></div>"#
        );
        assert!(page.contains(&warning), "{visibility}: {page}");
    }
}

#[tokio::test]
async fn a_create_refused_for_a_reason_that_only_resembles_a_known_one_is_the_failure_page() {
    // The reasons are compared exactly: a refusal naming the name or the description in other
    // words is no banner of theirs, and a 403 that is not lorehub's create refusal (the gateway's api
    // key policy) is not the not-allowed banner.
    for (status, reason) in [
        (StatusCode::BAD_REQUEST, "Invalid repository name"),
        (
            StatusCode::BAD_REQUEST,
            "lorehub: malformed repository description, and more",
        ),
        (
            StatusCode::CONFLICT,
            "lorehub: repository id registered under another name",
        ),
        (StatusCode::FORBIDDEN, "api key policy forbids this operation"),
    ] {
        let f = fixture(&["read"]).await;
        f.gateway.state.lock().unwrap().write_status = Some((status, reason.to_string()));
        let response = f.post("/new", &f.signed("name=game2&visibility=public")).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR, "{reason}");
        let page = body(response).await;
        assert!(
            !page.contains(r#"<form class="form" method="post" action="/new">"#),
            "{reason}: {page}"
        );
    }
}

#[tokio::test]
async fn a_private_create_lore_refuses_for_no_known_reason_is_the_failure_page() {
    let f = fixture(&["read"]).await;
    f.gateway.state.lock().unwrap().write_status =
        Some((StatusCode::BAD_REQUEST, "lorehub: something else is wrong".to_string()));
    let response = f.post("/new", &f.signed("name=game2&visibility=private")).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = body(response).await;
    assert!(!page.contains("something else is wrong"), "{page}");
    assert!(
        !page.contains(r#"<form class="form" method="post" action="/new">"#),
        "{page}"
    );
}

#[tokio::test]
async fn the_settings_tab_is_hidden_and_refused_for_a_caller_without_admin_or_owner() {
    let f = fixture(&["read", "write"]).await;
    let page = body(f.get(&format!("/r/{REPO}/branches")).await).await;
    assert!(page.contains("Branches"), "{page}");
    assert!(!page.contains("/settings"), "{page}");
    assert_eq!(
        f.get(&format!("/r/{REPO}/settings")).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_settings_tab_is_on_an_empty_repository_for_a_caller_with_admin_or_owner() {
    let empty = |lore: &FakeLore, _: &FakeIssuer, _: &mut HashMap<&'static str, String>| {
        lore.state.lock().unwrap().branches[0].latest = Bytes::from_static(&[0; 32]);
    };
    for (actions, settings) in [
        (&["read", "write"][..], false),
        (&["read", "admin"][..], true),
        (&["read", "owner"][..], true),
    ] {
        let f = fixture_over(actions, None, empty).await;
        let href = escaped(&format!("/r/{REPO}"));
        let page = body(f.get(&format!("/r/{REPO}")).await).await;
        assert!(
            page.contains("This repository is empty") && page.contains("Quick start"),
            "{actions:?}: {page}"
        );
        let tab = format!(r#"<a class="tab" href="{href}/settings">Settings</a>"#);
        assert_eq!(page.contains(&tab), settings, "{actions:?}: {page}");
        assert_eq!(
            f.get(&format!("/r/{REPO}/settings")).await.status() == StatusCode::OK,
            settings,
            "{actions:?}"
        );
    }
}

#[tokio::test]
async fn the_settings_tab_shows_the_danger_zone_to_an_owner_only() {
    for (action, danger) in [("admin", false), ("owner", true)] {
        let f = fixture(&["read", action]).await;
        let href = escaped(&format!("/r/{REPO}"));
        let page = body(f.get(&format!("/r/{REPO}/branches")).await).await;
        assert!(
            page.contains(&format!(r#"<a class="tab" href="{href}/settings">Settings</a>"#)),
            "{page}"
        );
        let response = f.get(&format!("/r/{REPO}/settings")).await;
        assert_eq!(response.status(), StatusCode::OK, "{action}");
        let page = body(response).await;
        assert!(
            page.contains(&format!(r#"<a class="tab on" href="{href}/settings">Settings</a>"#)),
            "{page}"
        );
        assert_eq!(page.contains("Danger zone"), danger, "{action}: {page}");
        let form = format!(r#"<form class="form" method="post" action="{href}/delete">"#);
        assert_eq!(page.contains(&form), danger, "{action}: {page}");
        if danger {
            assert!(
                page.contains(&format!(r#"name="csrf" value="{}""#, f.session.csrf)),
                "{page}"
            );
            assert!(
                page.contains(r#"Type <span class="mono">game</span> to confirm"#),
                "{page}"
            );
        }
    }
}

#[tokio::test]
async fn a_delete_without_the_csrf_token_is_refused_and_calls_no_op() {
    let f = fixture(&["read", "owner"]).await;
    let response = f.post(&format!("/r/{REPO}/delete"), "confirm_name=game").await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(f.writes().is_empty(), "{:?}", f.writes());
}

#[tokio::test]
async fn a_delete_calls_the_op_with_the_typed_name_and_goes_back_to_the_list() {
    let f = fixture(&["read", "owner"]).await;
    let response = f
        .post(&format!("/r/{REPO}/delete"), &f.signed("confirm_name=game"))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/repositories");
    let writes = f.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].path, format!("/lorehub/repositories/{REPO}/delete"));
    assert_eq!(writes[0].body, serde_json::json!({ "confirm_name": "game" }));
}

#[tokio::test]
async fn a_delete_refused_for_the_name_is_its_banner_on_the_settings_tab() {
    let f = fixture(&["read", "owner"]).await;
    f.gateway.state.lock().unwrap().write_status = Some((StatusCode::BAD_REQUEST, NAME_MISMATCH.to_string()));
    let response = f
        .post(&format!("/r/{REPO}/delete"), &f.signed("confirm_name=gmae"))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body(response).await;
    assert!(
        page.contains(r#"<div class="grow">Type the repository name exactly to delete it.</div>"#),
        "{page}"
    );
    assert!(page.contains(r#"value="gmae""#), "{page}");
}

#[tokio::test]
async fn a_delete_refused_as_invalid_for_another_reason_is_the_failure_page() {
    // Only the name reasons are the name banner: another Invalid, or one that only resembles
    // them, is the failure page.
    for reason in [
        "lorehub: malformed repository id",
        "lorehub: confirm_name does not match the repository name!",
    ] {
        let f = fixture(&["read", "owner"]).await;
        f.gateway.state.lock().unwrap().write_status = Some((StatusCode::BAD_REQUEST, reason.to_string()));
        let response = f
            .post(&format!("/r/{REPO}/delete"), &f.signed("confirm_name=game"))
            .await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR, "{reason}");
        let page = body(response).await;
        assert!(!page.contains("Type the repository name exactly"), "{reason}: {page}");
        assert!(!page.contains("Danger zone"), "{reason}: {page}");
    }
}

#[tokio::test]
async fn a_delete_lore_forbids_is_the_failure_page() {
    let f = fixture(&["read", "owner"]).await;
    let reason = "lorehub: may not unregister the repository";
    f.gateway.state.lock().unwrap().write_status = Some((StatusCode::FORBIDDEN, reason.to_string()));
    let response = f
        .post(&format!("/r/{REPO}/delete"), &f.signed("confirm_name=game"))
        .await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let page = body(response).await;
    assert!(!page.contains("Danger zone"), "{page}");
}

#[tokio::test]
async fn a_delete_the_op_finds_unavailable_is_the_retry_page() {
    let f = fixture(&["read", "owner"]).await;
    f.gateway.state.lock().unwrap().write_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let response = f
        .post(&format!("/r/{REPO}/delete"), &f.signed("confirm_name=game"))
        .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// The banner of the Settings tab holding `text`.
fn banner(text: &str) -> String {
    format!(r#"<div class="grow">{text}</div></div>"#)
}

#[tokio::test]
async fn the_settings_tab_lists_the_members_with_their_role_and_the_roles_the_caller_may_give() {
    let f = fixture(&["read", "admin"]).await;
    f.members();
    let response = f.get(&format!("/r/{REPO}/settings")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    let href = escaped(&format!("/r/{REPO}"));
    assert!(
        page.contains(r#"<div class="panel-title">Members</div><div class="panel-meta">3</div>"#),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"<b class="mono">{HANDLE}</b> <span class="badge plain">you</span>"#
        )),
        "{page}"
    );
    assert!(
        page.contains(r#"<b class="mono">jonas.l</b></td><td><span class="badge ok">creator</span>"#),
        "{page}"
    );
    // A row whose role the caller may not grant shows only its badge: no form, select or buttons.
    assert!(
        page.contains(r#"<span class="badge ok">creator</span></td><td class="act"></td></tr>"#),
        "{page}"
    );
    assert!(!page.contains("New role for jonas.l"), "{page}");
    assert!(!page.contains(r#"value="p-jonas""#), "{page}");
    assert!(!page.contains(r#"value="creator""#), "{page}");
    // A row whose role the caller may grant offers the grantable roles, its own chosen.
    let elena = r#"<select class="select" name="role" aria-label="New role for elena.p"><option value="viewer">viewer</option><option value="developer">developer</option><option value="lead" selected>lead</option><option value="admin">admin</option></select>"#;
    assert!(page.contains(elena), "{page}");
    let change = format!(
        r#"<form class="row" style="gap: 6px; justify-content: flex-end" method="post" action="{href}/members/change">"#
    );
    assert_eq!(page.matches(&change).count(), 2, "{page}");
    assert!(
        page.contains(r#"name="user" value="p-elena"><input type="hidden" name="shown_role" value="lead">"#),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"formaction="{href}/members/remove">Remove</button>"#)),
        "{page}"
    );
    // The add form offers the grantable roles only, developer first chosen.
    assert!(
        page.contains(&format!(r#"<form class="form" method="post" action="{href}/members">"#)),
        "{page}"
    );
    let add = r#"<select id="mr" name="role" class="select"><option value="viewer">viewer</option><option value="developer" selected>developer</option><option value="lead">lead</option><option value="admin">admin</option></select>"#;
    assert!(page.contains(add), "{page}");
    let foot = "Only roles you may grant are listed in Change role. You can grant a role only if you hold every action it holds. The last holder of owner cannot be removed or demoted.";
    assert!(page.contains(foot), "{page}");
    assert_eq!(
        page.matches(&format!(r#"name="csrf" value="{}""#, f.session.csrf))
            .count(),
        5 + 6,
        "{page}"
    );
    let lists: Vec<_> = f
        .gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/members/list"))
        .collect();
    assert_eq!(lists.len(), 1, "{lists:?}");
    assert_eq!(lists[0].path, format!("/lorehub/repositories/{REPO}/members/list"));
    let bearer = f.session.login.lock().await.access_token.clone();
    assert_eq!(lists[0].bearer.as_deref(), Some(format!("Bearer {bearer}").as_str()));
}

#[tokio::test]
async fn the_settings_tab_knows_the_callers_own_row_by_user_id_never_the_handle() {
    let f = fixture(&["read", "admin"]).await;
    f.gateway.state.lock().unwrap().members = Some(serde_json::json!({
        "members": [
            { "user": "p-other", "handle": HANDLE, "role": "lead" },
            { "user": USER_ID, "handle": "aiko.renamed", "role": "admin" },
        ],
        "grantable": ["viewer"],
    }));
    let response = f.get(&format!("/r/{REPO}/settings")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await;
    let you = r#"</b> <span class="badge plain">you</span>"#;
    assert!(!page.contains(&format!(r#"<b class="mono">{HANDLE}{you}"#)), "{page}");
    assert!(
        page.contains(&format!(r#"<b class="mono">aiko.renamed{you}"#)),
        "{page}"
    );
    assert_eq!(page.matches(you).count(), 1, "{page}");
}

#[tokio::test]
async fn a_caller_without_admin_or_owner_sees_no_members_and_lore_members_is_not_called() {
    let f = fixture(&["read", "write"]).await;
    f.members();
    assert_eq!(
        f.get(&format!("/r/{REPO}/settings")).await.status(),
        StatusCode::NOT_FOUND
    );
    let page = body(f.get(&format!("/r/{REPO}/branches")).await).await;
    assert!(!page.contains("Members") && !page.contains("Add member"), "{page}");
    assert_eq!(f.member_lists(), 0);
}

#[tokio::test]
async fn a_member_write_without_the_csrf_token_is_refused_and_calls_no_op() {
    let f = fixture(&["read", "admin"]).await;
    for (path, form) in [
        ("members", "handle=elena.p&role=developer"),
        ("members/change", "user=p-jonas&role=lead&shown_role=creator"),
        ("members/remove", "csrf=wrong&user=p-jonas&shown_role=creator"),
    ] {
        let response = f.post(&format!("/r/{REPO}/{path}"), form).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert!(f.writes().is_empty(), "{:?}", f.writes());
}

#[tokio::test]
async fn each_member_write_calls_its_op_as_the_user_and_goes_back_to_the_settings_tab() {
    let cases = [
        (
            "members",
            "handle=elena.p&role=developer",
            serde_json::json!({ "handle": "elena.p", "role": "developer" }),
        ),
        (
            "members/change",
            "user=p-jonas&role=lead&shown_role=creator",
            serde_json::json!({ "user": "p-jonas", "role": "lead", "shown_role": "creator" }),
        ),
        (
            "members/remove",
            "user=p-jonas&role=creator&shown_role=creator",
            serde_json::json!({ "user": "p-jonas", "shown_role": "creator" }),
        ),
    ];
    for (path, form, sent) in cases {
        let f = fixture(&["read", "admin"]).await;
        let response = f.post(&format!("/r/{REPO}/{path}"), &f.signed(form)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        assert_eq!(location(&response), format!("/r/{REPO}/settings"));
        let writes = f.writes();
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert_eq!(writes[0].path, format!("/lorehub/repositories/{REPO}/{path}"));
        assert_eq!(writes[0].body, sent, "{path}");
        let bearer = f.session.login.lock().await.access_token.clone();
        assert_eq!(writes[0].bearer.as_deref(), Some(format!("Bearer {bearer}").as_str()));
    }
}

#[tokio::test]
async fn each_add_refusal_is_its_banner_on_the_add_form_with_the_values_sent() {
    let cases = [
        (
            StatusCode::BAD_REQUEST,
            UNKNOWN_HANDLE,
            r#"No account has the handle <span class="mono">elena.q</span>."#,
        ),
        (
            StatusCode::CONFLICT,
            ALREADY_MEMBER,
            r#"<span class="mono">elena.q</span> is already a member of this repository."#,
        ),
        (
            StatusCode::FORBIDDEN,
            ROLE_NOT_HELD,
            r#"You may not grant <span class="mono">lead</span>: it holds actions you do not hold."#,
        ),
    ];
    for (status, reason, text) in cases {
        let f = fixture(&["read", "admin"]).await;
        f.members();
        f.gateway.state.lock().unwrap().write_status = Some((status, reason.to_string()));
        let response = f
            .post(&format!("/r/{REPO}/members"), &f.signed("handle=elena.q&role=lead"))
            .await;
        assert_eq!(response.status(), status, "{reason}");
        let page = body(response).await;
        let banner = format!(
            r#"<div class="banner err" style="margin-bottom: 12px">{}"#,
            banner(text)
        );
        assert!(page.contains(&banner), "{reason}: {page}");
        assert!(page.contains(r#"value="elena.q""#), "{page}");
        let add = r#"<option value="lead" selected>lead</option><option value="admin">admin</option></select><div class="help">"#;
        assert!(page.contains(add), "{page}");
    }
}

#[tokio::test]
async fn each_change_or_remove_refusal_is_its_banner_on_the_members() {
    let changed = "The member&#x27;s role changed since you loaded this page. Reload and try again.";
    let last = "The last holder of owner cannot be removed or demoted.";
    let cases = [
        (
            "members/change",
            StatusCode::FORBIDDEN,
            ROLE_NOT_HELD,
            r#"You may not grant <span class="mono">lead</span>: it holds actions you do not hold."#,
        ),
        ("members/change", StatusCode::CONFLICT, LAST_OWNER, last),
        ("members/change", StatusCode::CONFLICT, MEMBER_CHANGED, changed),
        ("members/remove", StatusCode::CONFLICT, LAST_OWNER, last),
        ("members/remove", StatusCode::CONFLICT, MEMBER_CHANGED, changed),
    ];
    for (path, status, reason, text) in cases {
        let f = fixture(&["read", "admin"]).await;
        f.members();
        f.gateway.state.lock().unwrap().write_status = Some((status, reason.to_string()));
        let form = f.signed("user=p-jonas&role=lead&shown_role=creator");
        let response = f.post(&format!("/r/{REPO}/{path}"), &form).await;
        assert_eq!(response.status(), status, "{path} {reason}");
        let page = body(response).await;
        let banner = format!(r#"<div class="banner err" style="margin: 12px">{}"#, banner(text));
        assert!(page.contains(&banner), "{path} {reason}: {page}");
        assert!(page.contains(r#"<b class="mono">jonas.l</b>"#), "{page}");
    }
}

#[tokio::test]
async fn a_member_write_refused_for_another_reason_is_the_failure_page() {
    // The reasons are compared exactly, and each with its own op and status: a refusal for
    // another reason, or one that only resembles a known one, is no banner.
    let cases = [
        (
            "members",
            StatusCode::BAD_REQUEST,
            "lorehub: not a role a member can be given",
        ),
        (
            "members",
            StatusCode::FORBIDDEN,
            "lorehub: managing members needs admin or owner on the repository",
        ),
        ("members", StatusCode::BAD_REQUEST, "lorehub: no user has that handle!"),
        ("members", StatusCode::CONFLICT, UNKNOWN_HANDLE),
        (
            "members/change",
            StatusCode::FORBIDDEN,
            "lorehub: that member's role has actions you do not hold on the repository",
        ),
        ("members/change", StatusCode::BAD_REQUEST, LAST_OWNER),
        ("members/remove", StatusCode::FORBIDDEN, ROLE_NOT_HELD),
        ("members/remove", StatusCode::CONFLICT, ALREADY_MEMBER),
    ];
    for (path, status, reason) in cases {
        let f = fixture(&["read", "admin"]).await;
        f.members();
        f.gateway.state.lock().unwrap().write_status = Some((status, reason.to_string()));
        let form = f.signed("handle=elena.q&user=p-jonas&role=lead&shown_role=creator");
        let response = f.post(&format!("/r/{REPO}/{path}"), &form).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR, "{path} {reason}");
        let page = body(response).await;
        assert!(
            !page.contains("Add member") && !page.contains("banner err"),
            "{path} {reason}: {page}"
        );
    }
}

#[tokio::test]
async fn a_post_that_draws_a_page_over_a_missed_shell_count_offers_no_retry_of_the_post() {
    // A link only GETs: a Retry of the POST's URL would answer 405, so neither the stale banner nor the state page
    // draws one.
    for (status, reason) in [
        (StatusCode::BAD_REQUEST, UNKNOWN_HANDLE),
        (StatusCode::SERVICE_UNAVAILABLE, "down"),
    ] {
        let f = fixture(&["read", "admin"]).await;
        f.members();
        {
            let mut state = f.gateway.state.lock().unwrap();
            state.write_status = Some((status, reason.to_string()));
            state.my_locks_delay = Some(Duration::from_secs(5));
        }
        let response = f
            .post(&format!("/r/{REPO}/members"), &f.signed("handle=elena.q&role=lead"))
            .await;
        assert_eq!(response.status(), status, "{reason}");
        let page = body(response).await;
        if status == StatusCode::BAD_REQUEST {
            let stale = "Some of this page could not be read, so it may be incomplete or out of date.";
            assert!(page.contains(stale), "the Settings tab is partial: {page}");
        } else {
            assert!(page.contains("Lore is not answering"), "{page}");
        }
        assert!(!page.contains(">Retry<"), "{reason}: {page}");
    }
}

#[tokio::test]
async fn the_branch_protection_panel_is_drawn_for_a_holder_of_set_protected_only() {
    for (actions, drawn) in [
        (&["read", "admin", "set-protected"][..], true),
        (&["read", "admin", "owner"][..], false),
    ] {
        let f = fixture(actions).await;
        let response = f.get(&format!("/r/{REPO}/settings")).await;
        assert_eq!(response.status(), StatusCode::OK, "{actions:?}");
        let page = body(response).await;
        let href = escaped(&format!("/r/{REPO}"));
        assert_eq!(page.contains("Branch protection"), drawn, "{actions:?}: {page}");
        let form = format!(r#"<form class="form" method="post" action="{href}/protect">"#);
        assert_eq!(page.contains(&form), drawn, "{actions:?}: {page}");
        if drawn {
            let input = r#"<input id="bp" name="branch" class="input mono" style="width: 100%" value="">"#;
            assert!(page.contains(input), "{page}");
            let buttons = r#"<button class="btn primary" type="submit" name="protected" value="true">Protect</button><button class="btn" type="submit" name="protected" value="false">Unprotect</button>"#;
            assert!(page.contains(buttons), "{page}");
            let foot =
                "The current protection state is not shown here. Protect and Unprotect set it for the named branch.";
            assert!(page.contains(foot), "{page}");
            // The details form, the members' add form, the protect form, the Merge rules, Approvals per branch, Code
            // owners, Required checks and Branch cleanup forms, the Issues & Docs create form and the sign-out form each carry the token.
            assert_eq!(
                page.matches(&format!(r#"name="csrf" value="{}""#, f.session.csrf))
                    .count(),
                4 + 6,
                "{page}"
            );
        }
    }
}

#[tokio::test]
async fn the_visibility_panel_shows_the_visibility_the_anonymous_list_gives_to_an_owner_only() {
    let private = r#"<input type="radio" name="visibility" value="private" checked>"#;
    let public = r#"<input type="radio" name="visibility" value="public" checked>"#;
    let cases = [
        (
            &["read", "owner"][..],
            Some(false),
            Some((r#"<span class="badge plain">Private</span></div>"#, private, "false")),
        ),
        (
            &["read", "owner"][..],
            Some(true),
            Some((r#"<span class="badge info">Public</span></div>"#, public, "true")),
        ),
        // Without the anonymous client the page cannot know the visibility.
        (&["read", "owner"][..], None, None),
        (&["read", "admin"][..], Some(true), None),
    ];
    for (actions, anonymous, drawn) in cases {
        let f = fixture_with(actions, anonymous).await;
        let response = f.get(&format!("/r/{REPO}/settings")).await;
        assert_eq!(response.status(), StatusCode::OK, "{actions:?} {anonymous:?}");
        let page = body(response).await;
        let href = escaped(&format!("/r/{REPO}"));
        let form = format!(r#"<form class="form" method="post" action="{href}/visibility">"#);
        assert_eq!(
            page.contains(&form),
            drawn.is_some(),
            "{actions:?} {anonymous:?}: {page}"
        );
        assert_eq!(
            page.contains("Save visibility"),
            drawn.is_some(),
            "{actions:?} {anonymous:?}: {page}"
        );
        let Some((meta, checked, shown)) = drawn else { continue };
        let head = format!(r#"<div class="panel-title">Visibility</div><div class="panel-meta">{meta}"#);
        assert!(page.contains(&head), "{page}");
        assert!(page.contains(checked), "{page}");
        // The one radio, and the two Merge rules checkboxes (both on by default).
        assert_eq!(page.matches(" checked>").count(), 1 + 2, "{page}");
        assert!(
            page.contains(&format!(r#"<input type="hidden" name="shown_public" value="{shown}">"#)),
            "{page}"
        );
        assert!(
            page.contains("Anyone can browse it, signed in or not. Only members can push."),
            "{page}"
        );
    }
}

#[tokio::test]
async fn an_owner_sees_no_visibility_panel_when_the_public_list_was_not_read_whole() {
    // `REPO` is public each time, but the page could only read it as private.
    let f = fixture_with(&["read", "owner"], Some(true)).await;
    f.gateway.state.lock().unwrap().public_status = Some((StatusCode::INTERNAL_SERVER_ERROR, String::new()));
    assert_no_visibility_panel(&f, "a failing public list").await;
    // `REPO` listed past the cut, behind `LISTING_CAP` other public repositories.
    let past_cut = |fake: &FakeLore, _: &FakeIssuer, _: &mut HashMap<&'static str, String>| {
        let mut state = fake.state.lock().unwrap();
        let other = |i: usize| {
            let mut id = vec![0xee; 8];
            id.extend((i as u64).to_be_bytes());
            Repository {
                id: Bytes::from(id),
                name: format!("other{i}"),
                ..Default::default()
            }
        };
        let mut public: Vec<_> = (0..LISTING_CAP).map(other).collect();
        public.extend(state.repositories.clone());
        state.public = public;
    };
    let f = fixture_over(&["read", "owner"], Some(true), past_cut).await;
    assert_no_visibility_panel(&f, "a cut public list").await;
}

#[tokio::test]
async fn an_owner_sees_their_public_repository_public_when_the_merge_cuts_before_it() {
    // The public list is whole (`LISTING_CAP` rows), but the user's second repository leaves room
    // for only `LISTING_CAP - 2` of the `LISTING_CAP - 1` public-only rows ahead of `REPO`.
    let merge_cuts = |fake: &FakeLore, _: &FakeIssuer, _: &mut HashMap<&'static str, String>| {
        let mut state = fake.state.lock().unwrap();
        let other = |i: usize| {
            let mut id = vec![0xee; 8];
            id.extend((i as u64).to_be_bytes());
            Repository {
                id: Bytes::from(id),
                name: format!("other{i}"),
                ..Default::default()
            }
        };
        let tools = Repository {
            id: Bytes::from(vec![0xdd; 16]),
            name: "tools".to_string(),
            ..Default::default()
        };
        let mut public: Vec<_> = (0..LISTING_CAP - 1).map(other).collect();
        public.extend(state.repositories.clone());
        state.public = public;
        state.repositories.push(tools);
    };
    let f = fixture_over(&["read", "owner"], Some(true), merge_cuts).await;
    let page = body(f.get(&format!("/r/{REPO}/settings")).await).await;
    let head = r#"<div class="panel-title">Visibility</div><div class="panel-meta"><span class="badge info">Public</span></div>"#;
    assert!(page.contains(head), "{page}");
    assert!(
        page.contains(r#"<input type="hidden" name="shown_public" value="true">"#),
        "{page}"
    );
}

#[tokio::test]
async fn an_empty_public_list_shows_an_owner_their_repository_private() {
    let none_public = |lore: &FakeLore, issuer: &FakeIssuer, _: &mut HashMap<&'static str, String>| {
        lore.state.lock().unwrap().public.clear();
        issuer.set_public(&[]);
    };
    let f = fixture_over(&["read", "owner"], Some(false), none_public).await;
    let page = body(f.get(&format!("/r/{REPO}/settings")).await).await;
    let head = r#"<div class="panel-title">Visibility</div><div class="panel-meta"><span class="badge plain">Private</span></div>"#;
    assert!(page.contains(head), "{page}");
}

/// The settings tab of `REPO` drawn for `f`'s owner without the Visibility panel.
async fn assert_no_visibility_panel(f: &Fixture, case: &str) {
    let response = f.get(&format!("/r/{REPO}/settings")).await;
    assert_eq!(response.status(), StatusCode::OK, "{case}");
    let page = body(response).await;
    assert!(page.contains("Delete repository"), "{case}: {page}");
    assert!(!page.contains("Save visibility"), "{case}: {page}");
    assert!(
        !page.contains(r#"<div class="panel-title">Visibility</div>"#),
        "{case}: {page}"
    );
}

#[tokio::test]
async fn a_protect_or_visibility_write_without_the_csrf_token_is_refused_and_calls_no_op() {
    let f = fixture_with(&["read", "owner", "set-protected"], Some(false)).await;
    for (path, form) in [
        ("protect", "branch=main&protected=true"),
        ("protect", "csrf=wrong&branch=main&protected=false"),
        ("visibility", "visibility=public&shown_public=false"),
        ("visibility", "csrf=wrong&visibility=public&shown_public=false"),
    ] {
        let response = f.post(&format!("/r/{REPO}/{path}"), form).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path} {form}");
    }
    assert!(f.writes().is_empty(), "{:?}", f.writes());
}

#[tokio::test]
async fn protect_unprotect_and_set_visibility_call_their_op_as_the_user_and_go_back_to_the_settings_tab() {
    let cases = [
        (
            "protect",
            "branch=release%2F1&protected=true",
            serde_json::json!({ "branch": "release/1", "protected": true }),
        ),
        (
            "protect",
            "branch=main&protected=false",
            serde_json::json!({ "branch": "main", "protected": false }),
        ),
        (
            "visibility",
            "visibility=public&shown_public=false",
            serde_json::json!({ "public": true, "shown_public": false }),
        ),
        (
            "visibility",
            "visibility=private&shown_public=true",
            serde_json::json!({ "public": false, "shown_public": true }),
        ),
    ];
    for (path, form, sent) in cases {
        let f = fixture_with(&["read", "owner", "set-protected"], Some(false)).await;
        let response = f.post(&format!("/r/{REPO}/{path}"), &f.signed(form)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path} {form}");
        assert_eq!(location(&response), format!("/r/{REPO}/settings"));
        let writes = f.writes();
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert_eq!(writes[0].path, format!("/lorehub/repositories/{REPO}/{path}"));
        assert_eq!(writes[0].body, sent, "{path} {form}");
        let bearer = f.session.login.lock().await.access_token.clone();
        assert_eq!(writes[0].bearer.as_deref(), Some(format!("Bearer {bearer}").as_str()));
    }
}

#[tokio::test]
async fn a_protect_or_visibility_form_missing_its_choice_is_refused_and_calls_no_op() {
    let f = fixture_with(&["read", "owner", "set-protected"], Some(false)).await;
    for (path, form) in [
        ("protect", "branch=main"),
        ("protect", "branch=main&protected=yes"),
        ("visibility", "shown_public=false"),
        ("visibility", "visibility=internal&shown_public=false"),
        ("visibility", "visibility=public"),
    ] {
        let response = f.post(&format!("/r/{REPO}/{path}"), &f.signed(form)).await;
        assert!(
            response.status().is_client_error(),
            "{path} {form}: {}",
            response.status()
        );
    }
    assert!(f.writes().is_empty(), "{:?}", f.writes());
}

#[tokio::test]
async fn each_protect_refusal_is_its_banner_on_the_branch_protection_panel_with_the_name_sent() {
    let cases = [
        (
            StatusCode::BAD_REQUEST,
            NO_SUCH_BRANCH,
            r#"No branch of this repository is named <span class="mono">release-1</span>."#,
        ),
        (
            StatusCode::BAD_REQUEST,
            SEVERAL_BRANCHES,
            r#"Several branches of this repository are named <span class="mono">release-1</span>."#,
        ),
        (StatusCode::BAD_REQUEST, MALFORMED_BRANCH, "Type a branch name."),
        // Without a loreserver lorehub answers Unavailable (I8): the mockup's banner.
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "lorehub: no loreserver is configured",
            "Protection is unavailable right now. Try again later.",
        ),
    ];
    for (status, reason, text) in cases {
        let f = fixture(&["read", "admin", "set-protected"]).await;
        f.gateway.state.lock().unwrap().write_status = Some((status, reason.to_string()));
        let response = f
            .post(
                &format!("/r/{REPO}/protect"),
                &f.signed("branch=release-1&protected=true"),
            )
            .await;
        assert_eq!(response.status(), status, "{reason}");
        let page = body(response).await;
        let banner = format!(
            r#"<div class="banner err" style="margin-bottom: 12px">{}"#,
            banner(text)
        );
        assert!(page.contains(&banner), "{reason}: {page}");
        assert!(
            page.contains(r#"name="branch" class="input mono" style="width: 100%" value="release-1">"#),
            "{page}"
        );
    }
}

#[tokio::test]
async fn each_visibility_refusal_is_its_banner_on_the_visibility_panel() {
    let changed = "The visibility changed since you loaded this page. Reload and try again.";
    let role =
        "Making a repository public is refused right now: an operator must fix lorehub&#x27;s public-viewer role.";
    let cases = [
        (StatusCode::CONFLICT, VISIBILITY_CHANGED, changed),
        (
            StatusCode::BAD_REQUEST,
            VISIBILITY_UNCHANGED,
            "Choose the other visibility to change it.",
        ),
        (StatusCode::BAD_REQUEST, PUBLIC_ROLE_MISSING, role),
        (StatusCode::BAD_REQUEST, PUBLIC_ROLE_TOO_BROAD, role),
        (
            StatusCode::BAD_REQUEST,
            PUBLIC_NOT_CONFIGURED,
            "Public repositories are not available on this server.",
        ),
    ];
    for (status, reason, text) in cases {
        let f = fixture_with(&["read", "owner"], Some(false)).await;
        f.gateway.state.lock().unwrap().write_status = Some((status, reason.to_string()));
        let response = f
            .post(
                &format!("/r/{REPO}/visibility"),
                &f.signed("visibility=public&shown_public=false"),
            )
            .await;
        assert_eq!(response.status(), status, "{reason}");
        let page = body(response).await;
        let banner = format!(
            r#"<div class="banner err" style="margin-bottom: 12px">{}"#,
            banner(text)
        );
        assert!(page.contains(&banner), "{reason}: {page}");
        assert!(page.contains("Save visibility"), "{page}");
    }
}

#[tokio::test]
async fn a_protect_or_visibility_write_refused_for_another_reason_is_the_failure_page() {
    // The reasons are compared exactly, and each with its own op and status: a refusal for
    // another reason, or one that only resembles a known one, is no banner.
    let cases = [
        (
            "protect",
            StatusCode::BAD_REQUEST,
            "lorehub: malformed repository id",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "protect",
            StatusCode::BAD_REQUEST,
            "No branch of this repository has this name",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "protect",
            StatusCode::CONFLICT,
            NO_SUCH_BRANCH,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "protect",
            StatusCode::BAD_REQUEST,
            VISIBILITY_UNCHANGED,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "protect",
            StatusCode::FORBIDDEN,
            "lorehub: protecting a branch needs set-protected on the repository",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "visibility",
            StatusCode::BAD_REQUEST,
            VISIBILITY_CHANGED,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "visibility",
            StatusCode::CONFLICT,
            VISIBILITY_UNCHANGED,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "visibility",
            StatusCode::BAD_REQUEST,
            "Make public is refused: lorehub's public-viewer role is missing.",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "visibility",
            StatusCode::BAD_REQUEST,
            NO_SUCH_BRANCH,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "visibility",
            StatusCode::FORBIDDEN,
            "lorehub: setting a repository's visibility needs owner on the repository",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        // Only a protect has a banner for Unavailable; a visibility change is the retry page.
        (
            "visibility",
            StatusCode::SERVICE_UNAVAILABLE,
            "down",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ];
    for (path, status, reason, answered) in cases {
        let f = fixture_with(&["read", "owner", "set-protected"], Some(false)).await;
        f.gateway.state.lock().unwrap().write_status = Some((status, reason.to_string()));
        let form = f.signed("branch=main&protected=true&visibility=public&shown_public=false");
        let response = f.post(&format!("/r/{REPO}/{path}"), &form).await;
        assert_eq!(response.status(), answered, "{path} {reason}");
        let page = body(response).await;
        assert!(
            !page.contains("Branch protection") && !page.contains("banner err"),
            "{path} {reason}: {page}"
        );
    }
}

#[tokio::test]
async fn the_merge_rules_panel_shows_review_defaults_while_none_are_stored() {
    let f = fixture(&["read", "admin"]).await;
    let page = body(f.get(&format!("/r/{REPO}/settings")).await).await;
    let href = escaped(&format!("/r/{REPO}"));
    assert!(page.contains(r#"<div class="panel-title">Merge rules</div><div class="panel-meta"><span class="badge plain">defaults</span></div>"#), "{page}");
    assert!(
        page.contains(&format!(r#"<form class="form" method="post" action="{href}/rules">"#)),
        "{page}"
    );
    assert!(
        page.contains(r#"<input type="hidden" name="shown_revision" value="0">"#),
        "{page}"
    );
    assert!(
        page.contains(r#"name="review_required" value="true" checked>"#),
        "{page}"
    );
    assert!(
        page.contains(r#"name="override_allowed" value="true" checked>"#),
        "{page}"
    );
    assert!(
        page.contains(
            r#"name="round_limit" class="input mono" type="number" min="1" max="20" style="width: 80px" value="2""#
        ),
        "{page}"
    );
    assert!(page.contains(r#"name="approvals_required" class="input mono" type="number" min="0" max="10" style="width: 80px" value="1""#), "{page}");
}

#[tokio::test]
async fn the_merge_rules_panel_shows_the_stored_rules_and_their_revision() {
    let f = fixture(&["read", "admin"]).await;
    f.gateway.state.lock().unwrap().reviews.rules = Some(serde_json::json!({
        "review_required": false, "round_limit": 5, "approvals_required": 3, "override_allowed": false, "revision": 4,
    }));
    let page = body(f.get(&format!("/r/{REPO}/settings")).await).await;
    assert!(!page.contains(r#"<span class="badge plain">defaults</span>"#), "{page}");
    assert!(
        page.contains(r#"<input type="hidden" name="shown_revision" value="4">"#),
        "{page}"
    );
    assert!(page.contains(r#"name="review_required" value="true">"#), "{page}");
    assert!(page.contains(r#"name="override_allowed" value="true">"#), "{page}");
    assert!(
        page.contains(
            r#"name="round_limit" class="input mono" type="number" min="1" max="20" style="width: 80px" value="5""#
        ),
        "{page}"
    );
    assert!(page.contains(r#"name="approvals_required" class="input mono" type="number" min="0" max="10" style="width: 80px" value="3""#), "{page}");
}

#[tokio::test]
async fn saving_the_merge_rules_posts_the_revision_the_form_showed_and_goes_back_to_the_settings_tab() {
    let f = fixture(&["read", "admin"]).await;
    let response = f
        .post(
            &format!("/r/{REPO}/rules"),
            &f.signed("shown_revision=0&review_required=true&round_limit=3&approvals_required=2"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), format!("/r/{REPO}/settings"));
    let writes = f.writes();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert_eq!(writes[0].path, format!("/review/repositories/{REPO}/rules"));
    assert_eq!(
        writes[0].body,
        serde_json::json!({
            "rules": { "review_required": true, "round_limit": 3, "approvals_required": 2, "override_allowed": false, "revision": 0 },
            "revision": 0,
        })
    );
    let page = body(f.get(&format!("/r/{REPO}/settings")).await).await;
    assert!(page.contains(r#"name="shown_revision" value="1""#), "{page}");
    assert!(page.contains(r#"name="override_allowed" value="true">"#), "{page}");
}

#[tokio::test]
async fn a_merge_rules_save_without_the_csrf_token_or_numbers_calls_no_op() {
    let f = fixture(&["read", "admin"]).await;
    let response = f
        .post(
            &format!("/r/{REPO}/rules"),
            "shown_revision=0&round_limit=3&approvals_required=2",
        )
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = f
        .post(
            &format!("/r/{REPO}/rules"),
            &f.signed("shown_revision=0&round_limit=x&approvals_required=2"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(f.writes().is_empty());
}

#[tokio::test]
async fn each_merge_rules_refusal_is_its_banner_on_the_panel() {
    let cases = [
        (
            StatusCode::CONFLICT,
            "the rules changed",
            "The merge rules changed since you loaded this page. Reload and try again.",
        ),
        (
            StatusCode::FORBIDDEN,
            "needs admin",
            "Only a lorehub admin or owner may change the merge rules.",
        ),
        (
            StatusCode::BAD_REQUEST,
            "round_limit must be 1 to 20",
            "The merge rules are refused: round_limit must be 1 to 20.",
        ),
    ];
    for (status, reason, text) in cases {
        let f = fixture(&["read", "admin"]).await;
        f.gateway.state.lock().unwrap().reviews.rules_refusal = Some((status, reason));
        let response = f
            .post(
                &format!("/r/{REPO}/rules"),
                &f.signed("shown_revision=0&round_limit=3&approvals_required=2"),
            )
            .await;
        assert_eq!(response.status(), status, "{reason}");
        let page = body(response).await;
        assert!(page.contains(&banner(text)), "{reason}: {page}");
    }
}

#[tokio::test]
async fn a_merge_rules_save_over_a_moved_revision_is_the_reload_banner() {
    let f = fixture(&["read", "admin"]).await;
    let page = body(f.get(&format!("/r/{REPO}/settings")).await).await;
    assert!(page.contains(r#"name="shown_revision" value="0""#));
    let first = f.signed("shown_revision=0&round_limit=3&approvals_required=2");
    assert_eq!(
        f.post(&format!("/r/{REPO}/rules"), &first).await.status(),
        StatusCode::SEE_OTHER
    );
    let response = f.post(&format!("/r/{REPO}/rules"), &first).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(page.contains("Reload and try again."), "{page}");
    assert!(page.contains(r#"name="shown_revision" value="1""#), "{page}");
}

/// A signed-in admin of `REPO`, which loreserver describes as `text`.
async fn described(actions: &[&str], text: &'static str) -> Fixture {
    fixture_over(actions, None, move |fake, _, _| {
        fake.state.lock().unwrap().repositories[0].description = text.to_string();
    })
    .await
}

impl Fixture {
    async fn settings_page(&self) -> String {
        body(self.get(&format!("/r/{REPO}/settings")).await).await
    }

    /// The bodies of the `lorehub.updateDetails` calls.
    fn saves(&self) -> Vec<serde_json::Value> {
        let path = format!("/lorehub/repositories/{REPO}/details");
        let calls = self.gateway.calls().into_iter().filter(|c| c.path == path);
        calls.map(|c| c.body).collect()
    }

    fn stored(&self, fields: serde_json::Value) {
        let fields = fields.as_object().unwrap().clone();
        self.gateway
            .state
            .lock()
            .unwrap()
            .details
            .insert(REPO.to_string(), fields);
    }
}

#[tokio::test]
async fn the_details_form_saves_a_repository_showing_loreservers_description_on_the_first_try() {
    let f = described(&["read", "admin"], "from loreserver").await;
    let page = f.settings_page().await;
    assert!(page.contains(">\nfrom loreserver</textarea>"), "{page}");
    assert!(!page.contains("shown_description"), "{page}");

    let form = f.signed("description=from+loreserver&topics=unreal%2C+game++cpp&shown_topics=");
    let saved = f.post(&format!("/r/{REPO}/details"), &form).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        f.saves(),
        [serde_json::json!({
            "description": "from loreserver", "topics": ["unreal", "game", "cpp"],
            "shown_description": null, "shown_topics": []
        })]
    );

    // The next form sends back what was stored.
    let page = f.settings_page().await;
    assert!(
        page.contains(r#"name="shown_description" value="from loreserver">"#),
        "{page}"
    );
    assert!(
        page.contains(r#"name="shown_topics" value="unreal game cpp">"#),
        "{page}"
    );
}

#[tokio::test]
async fn a_stored_empty_description_is_shown_and_sent_back_as_empty() {
    let f = described(&["read", "admin"], "from loreserver").await;
    f.stored(serde_json::json!({ "description": "" }));
    let page = f.settings_page().await;
    assert!(page.contains(r#"name="shown_description" value="">"#), "{page}");
    assert!(!page.contains("from loreserver"), "{page}");
}

#[tokio::test]
async fn a_save_over_changed_details_shows_the_stored_values_and_writes_nothing() {
    let f = described(&["read", "admin"], "").await;
    f.stored(serde_json::json!({ "description": "theirs", "topics": ["theirs-topic"] }));
    let form = f.signed("description=mine&topics=mine-topic&shown_description=old&shown_topics=");
    let response = f.post(&format!("/r/{REPO}/details"), &form).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let page = body(response).await;
    assert!(
        page.contains("Someone changed these details since you opened this page."),
        "{page}"
    );
    assert!(page.contains(">\ntheirs</textarea>"), "{page}");
    assert!(
        page.contains(r#"name="shown_description" value="theirs">"#) && page.contains(r#"value="theirs-topic""#),
        "{page}"
    );
    assert!(!page.contains(">\nmine<") && !page.contains("mine-topic"), "{page}");
    let stored = f.gateway.state.lock().unwrap().details[REPO].clone();
    assert_eq!(stored["description"], "theirs");
}

#[tokio::test]
async fn a_refused_save_shows_why_beside_the_field_and_keeps_what_was_sent_and_shown() {
    let long = "a".repeat(33);
    let eleven = "a+b+c+d+e+f+g+h+i+j+k";
    let over = "x".repeat(4097);
    let cases = [
        ("mine", "ok+C%2B%2B", "C++&quot; is not a topic", "dte"),
        ("mine", long.as_str(), "A topic is at most 32 characters.", "dte"),
        ("mine", eleven, "A repository has at most 10 topics.", "dte"),
        (over.as_str(), "a", "The description is over 4096 bytes.", "dde"),
    ];
    for (description, topics, message, field) in cases {
        let f = described(&["read", "admin"], "").await;
        let form = f.signed(&format!(
            "description={description}&topics={topics}&shown_description=was&shown_topics=before"
        ));
        let response = f.post(&format!("/r/{REPO}/details"), &form).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{message}");
        let page = body(response).await;
        let at = format!(r#"<div class="err-msg" id="{field}">"#);
        let shown = page.split_once(&at).unwrap_or_else(|| panic!("{message}: {page}")).1;
        assert!(shown.split("</div>").next().unwrap().contains(message), "{shown}");
        assert!(page.contains(&format!(">\n{description}</textarea>")), "{page}");
        assert!(
            page.contains(r#"name="shown_description" value="was">"#)
                && page.contains(r#"name="shown_topics" value="before">"#),
            "{page}"
        );
        assert!(!f.gateway.state.lock().unwrap().details.contains_key(REPO), "{message}");
    }
}

#[tokio::test]
async fn a_save_by_a_caller_who_lost_the_role_answers_not_found() {
    // What a gateway answers after the role is gone: the op refuses, and the list no longer names `admin`.
    let f = described(&["read"], "").await;
    f.gateway.state.lock().unwrap().write_status = Some((StatusCode::FORBIDDEN, MAY_NOT_EDIT_DETAILS.to_string()));
    let response = f.post(&format!("/r/{REPO}/details"), &f.signed("topics=a")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(!body(response).await.contains("Save details"));
    assert_eq!(f.saves().len(), 1);
}

#[tokio::test]
async fn a_details_save_without_the_csrf_token_is_refused_before_any_call() {
    let f = described(&["read", "admin"], "").await;
    let response = f
        .post(&format!("/r/{REPO}/details"), "description=x&topics=&shown_topics=")
        .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(f.gateway.calls(), []);
}

#[cfg(test)]
#[path = "manage_approvals_tests.rs"]
mod approvals_tests;
#[path = "manage_checks_tests.rs"]
mod checks_tests;
#[path = "manage_owners_tests.rs"]
mod owners_tests;
