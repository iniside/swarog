//! End-to-end tests for `/profile` over the fake issuer, fake lore, and fake gateway:
//! anonymous redirect, profile/sessions/PATs rendering, `"this browser"` session badge,
//! profile update + session cache sidebar sync, session/PAT revocation, PAT creation with
//! `urc-<id>` / `"all"` mapping and show-once secret banner, CSRF enforcement, and clean
//! stale-panel degradation on individual backend outages.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::Repository;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::auth::Timeouts;
use crate::config;
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::{FakeIssuer, HANDLE, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::merge_request_pages::tests::encoded;
use crate::session::{random_token, Login, Session, SESSION_COOKIE};
use crate::{router, Portal};

const REPO_HEX: &str = "0123456789abcdef0123456789abcdef";

struct ProfileFixture {
    _issuer: FakeIssuer,
    app: Router,
    session: Arc<Session>,
    cookie: String,
    gateway: FakeGateway,
}

async fn profile_fixture(sid: Option<&str>) -> ProfileFixture {
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        let id: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&REPO_HEX[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        state.repositories = vec![Repository {
            id: Bytes::from(id),
            name: "ashfall-game".to_string(),
            default_branch_name: "main".to_string(),
            ..Default::default()
        }];
    }
    let issuer = FakeIssuer::start().await;
    let gateway = FakeGateway::over(&fake);
    let addr = fake.serve(None).await;
    let served = gateway.serve().await;
    let mut vars = crate::tests::complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::LORE_GRPC_URL, format!("http://{addr}"));
    vars.insert(config::GATEWAY_URL, format!("http://{served}"));
    let portal = Arc::new(Portal::new(crate::tests::load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let now = Instant::now();
    let expires = now + Duration::from_secs(900);
    let login = Login {
        access_token: issuer.mint_login(),
        refresh_token: None,
        expires,
    };
    let cookie = random_token();
    let session = Session::with_sid(USER_ID.to_string(), HANDLE.to_string(), sid.map(str::to_string), login);
    portal.sessions.insert(cookie.clone(), session.clone(), expires, now);
    let app = router(portal).layer(MockConnectInfo(SocketAddr::from(([192, 0, 2, 1], 40000))));
    ProfileFixture {
        _issuer: issuer,
        app,
        session,
        cookie,
        gateway,
    }
}

impl ProfileFixture {
    async fn send(
        &self,
        request: axum::http::request::Builder,
        body: Body,
        with_cookie: bool,
    ) -> (StatusCode, Option<String>, String) {
        let request = if with_cookie {
            request.header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie))
        } else {
            request
        };
        let response = self.app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = to_bytes(response.into_body(), 1 << 22).await.unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap().replace("&#x2f;", "/");
        (status, location, text)
    }

    async fn get_profile(&self) -> (StatusCode, String) {
        let (status, _, body) = self.send(Request::get("/profile"), Body::empty(), true).await;
        (status, body)
    }

    async fn post_profile(&self, path: &str, form: &str, signed: bool) -> (StatusCode, Option<String>, String) {
        let body = if signed {
            format!("csrf={}&{form}", self.session.csrf)
        } else {
            form.to_string()
        };
        let req = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.send(req, Body::from(body), true).await
    }

    fn account_calls(&self) -> Vec<Call> {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.starts_with("/accounts/"))
            .collect()
    }
}

#[tokio::test]
async fn anonymous_get_profile_redirects_to_login() {
    let f = profile_fixture(None).await;
    let (status, location, _) = f.send(Request::get("/profile"), Body::empty(), false).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        location.as_deref().is_some_and(|l| l.starts_with("/login")),
        "{location:?}"
    );
    assert!(f.account_calls().is_empty());
}

#[tokio::test]
async fn get_profile_renders_identity_sessions_with_this_browser_and_pats_with_repo_names() {
    let f = profile_fixture(Some("sess-current")).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.profile.profile_name = Some("Aiko Tanaka".to_string());
        state.profile.show_profile_name = true;
        state
            .profile
            .add_session("sess-current", "Lore Portal", "authorization_code");
        state.profile.add_session("sess-cli", "Lore CLI", "device_code");
        state
            .profile
            .add_pat("build-agent", "read", Some(&format!("urc-{REPO_HEX}")));
        state.profile.add_pat("global-script", "write", None);
    }

    let (status, page) = f.get_profile().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Profile and devices"), "{page}");
    assert!(page.contains("Open Swarog account"), "{page}");
    assert!(page.contains("Aiko Tanaka"), "{page}");
    assert!(page.contains("user:user-1"), "{page}");
    assert!(!page.contains("<dt>Groups</dt>"), "Groups stays excluded: {page}");

    assert!(page.contains("this browser"), "{page}");
    assert!(
        page.contains(r#"<button class="btn sm" type="button" disabled>Revoke</button>"#),
        "{page}"
    );
    assert!(page.contains(r##"href="#revoke-session-sess-cli""##), "{page}");
    assert!(page.contains("Revoke session on"), "{page}");

    assert!(page.contains("build-agent"), "{page}");
    assert!(page.contains("read <span class=\"mono\">ashfall-game</span>"), "{page}");
    assert!(page.contains("global-script"), "{page}");
    assert!(page.contains("write all"), "{page}");
}

#[tokio::test]
async fn post_profile_updates_display_name_and_sidebar_and_renders_refusal_banner() {
    let f = profile_fixture(None).await;
    let (status, location, _) = f
        .post_profile(
            "/profile",
            &format!("profile_name={}&show_as=profile", encoded("Aiko T")),
            true,
        )
        .await;
    assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/profile")));
    assert_eq!(f.session.profile_name().as_deref(), Some("Aiko T"));

    let (status, page) = f.get_profile().await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains("<div><b>Aiko T</b></div>"),
        "sidebar foot reflects new profile_name: {page}"
    );

    f.gateway.state.lock().unwrap().profile.profile_write_status =
        Some((StatusCode::BAD_REQUEST, "profile name is invalid".to_string()));
    let (status, _, page) = f
        .post_profile(
            "/profile",
            &format!("profile_name={}&show_as=handle", encoded("Bad\nName")),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{page}");
    assert!(
        page.contains("Updating your profile was refused: profile name is invalid"),
        "{page}"
    );
}

#[tokio::test]
async fn post_profile_sessions_revoke_revokes_and_redirects_303() {
    let f = profile_fixture(Some("sess-current")).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state
            .profile
            .add_session("sess-current", "Lore Portal", "authorization_code");
        state.profile.add_session("sess-cli", "Lore CLI", "device_code");
    }

    let (status, location, _) = f
        .post_profile("/profile/sessions/revoke", "family_id=sess-cli", true)
        .await;
    assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/profile")));
    assert_eq!(f.gateway.state.lock().unwrap().profile.sessions.len(), 1);
    assert_eq!(
        f.gateway.state.lock().unwrap().profile.sessions[0]["id"],
        "sess-current"
    );
}

#[tokio::test]
async fn post_profile_pats_maps_repo_and_all_shows_secret_once_and_lists_summary() {
    let f = profile_fixture(None).await;

    let (status, _, page) = f
        .post_profile(
            "/profile/pats",
            &format!("name=nightly-check&resource={REPO_HEX}&access=write&expires_in_days=90"),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Token nightly-check created"), "{page}");
    assert!(
        page.contains("lore_pat_fake0001secret_1"),
        "plaintext token rendered: {page}"
    );
    assert!(
        page.contains("write <span class=\"mono\">ashfall-game</span>"),
        "{page}"
    );

    let create_call = f
        .account_calls()
        .into_iter()
        .find(|c| c.method == "POST" && c.path == "/accounts/pats")
        .expect("createPat called");
    assert_eq!(create_call.body["resource"], format!("urc-{REPO_HEX}"));
    assert_eq!(create_call.body["access"], "write");
    assert_eq!(create_call.body["expires_in_days"], 90);

    let (status, next_page) = f.get_profile().await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !next_page.contains("lore_pat_fake0001secret_1"),
        "secret must never reappear on GET: {next_page}"
    );
    assert!(next_page.contains("nightly-check"), "{next_page}");

    let (status, _, all_page) = f
        .post_profile(
            "/profile/pats",
            "name=all-repos&resource=all&access=read&expires_in_days=30",
            true,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{all_page}");
    assert!(all_page.contains("lore_pat_fake0002secret_2"), "{all_page}");
    let all_call = f
        .account_calls()
        .into_iter()
        .rfind(|c| c.method == "POST" && c.path == "/accounts/pats")
        .expect("second createPat called");
    assert_eq!(all_call.body["resource"], serde_json::Value::Null);
}

#[tokio::test]
async fn post_profile_pats_revoke_revokes_and_redirects_303() {
    let f = profile_fixture(None).await;
    let pat_id = {
        let mut state = f.gateway.state.lock().unwrap();
        state.profile.add_pat("ci-bot", "read", None)["id"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let (status, location, _) = f
        .post_profile("/profile/pats/revoke", &format!("pat_id={pat_id}"), true)
        .await;
    assert_eq!((status, location.as_deref()), (StatusCode::SEE_OTHER, Some("/profile")));
    assert!(f.gateway.state.lock().unwrap().profile.pats.is_empty());
}

#[tokio::test]
async fn every_post_with_missing_or_wrong_csrf_returns_403_without_calling_gateway() {
    let f = profile_fixture(None).await;
    let posts = [
        ("/profile", "profile_name=X&show_as=handle"),
        ("/profile/sessions/revoke", "family_id=sess-1"),
        ("/profile/pats", "name=tok&resource=all&access=read&expires_in_days=30"),
        ("/profile/pats/revoke", "pat_id=pat-1"),
    ];
    for (path, body) in posts {
        let (status, _, _) = f.post_profile(path, body, false).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "missing csrf on {path}");
        let (status, _, _) = f.post_profile(path, &format!("csrf=wrong&{body}"), false).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "wrong csrf on {path}");
    }
    assert!(f.account_calls().is_empty(), "{:?}", f.account_calls());
}

#[tokio::test]
async fn individual_panel_outages_degrade_cleanly_to_stale_state_without_500() {
    let f = profile_fixture(None).await;
    {
        let mut state = f.gateway.state.lock().unwrap();
        state.profile.me_status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
        state.profile.sessions_status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
        state.profile.pats_status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
        state.list_status = Some((StatusCode::SERVICE_UNAVAILABLE, String::new()));
    }

    let (status, page) = f.get_profile().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Some of this page could not be read"), "{page}");
    assert!(page.contains("Current profile settings could not be loaded"), "{page}");
    assert!(page.contains("Sessions unavailable"), "{page}");
    assert!(page.contains("Tokens unavailable"), "{page}");
}

#[tokio::test]
async fn reporting_is_off_by_default_and_needs_one_repository() {
    let f = profile_fixture(None).await;
    let (_, page) = f.get_profile().await;
    assert!(
        page.contains(r#"<input type="checkbox" name="report" value="true"><span>Report build statuses</span>"#),
        "{page}"
    );

    let form = "name=ci-token&resource=all&access=write&expires_in_days=180&report=true";
    let (status, _, page) = tokio::time::timeout(Duration::from_secs(60), f.post_profile("/profile/pats", form, true))
        .await
        .expect("the form answers in time");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{page}");
    for kept in [
        "Choose one repository to report build statuses, or clear this box.",
        r#"value="ci-token""#,
        r#"<option value="write" selected>"#,
        r#"<option value="180" selected>"#,
        r#"name="report" value="true" checked>"#,
    ] {
        assert!(page.contains(kept), "{kept} missing: {page}");
    }
    assert!(
        !f.account_calls()
            .iter()
            .any(|c| c.method == "POST" && c.path == "/accounts/pats"),
        "no token is created"
    );
}

#[tokio::test]
async fn the_created_token_names_the_report_right_only_when_it_was_given() {
    let f = profile_fixture(None).await;
    let form = format!("name=plain&resource={REPO_HEX}&access=read&expires_in_days=90");
    let (status, _, page) = f.post_profile("/profile/pats", &form, true).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(!page.contains(", report build statuses"), "{page}");

    let form = format!("name=ci&resource={REPO_HEX}&access=read&expires_in_days=90&report=true");
    let (status, _, page) = f.post_profile("/profile/pats", &form, true).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    // The created view and the token's row.
    assert_eq!(
        page.matches(r#"<span class="mono">ashfall-game</span>, report build statuses</"#)
            .count(),
        2,
        "{page}"
    );
    let sent: Vec<_> = f
        .account_calls()
        .into_iter()
        .filter(|c| c.method == "POST" && c.path == "/accounts/pats")
        .map(|c| c.body["report"].clone())
        .collect();
    assert_eq!(sent, [false, true]);
}
