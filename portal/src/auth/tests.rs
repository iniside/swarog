//! Sign-in against the in-process fake issuer: the code flow end to end, and each way a
//! callback or an ID token is refused.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::connect_info::{ConnectInfo, MockConnectInfo};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use tower::ServiceExt as _;
use url::Url;

use super::routes::{landing, safe_return_to};
use super::{deadline, Timeouts, MAX_TOKEN_LIFETIME};
use crate::browse_pages::COUNT_BUDGET;
use crate::config::{self, Config};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{silent_issuer, FakeIssuer, Faults, HANDLE, SESSION_ID, USER_ID};
use crate::limiter::Limiter;
use crate::lore::fake_lore::FakeLore;
use crate::session::{Capped, ProfileCache, LOGIN_COOKIE, SESSION_COOKIE};
use crate::tests::{complete, load};
use crate::{router, Portal};

pub(super) fn config_for(issuer: &Url) -> Config {
    let mut vars = complete();
    vars.insert(config::ISSUER, issuer.to_string());
    load(&vars).expect("config")
}

/// The TCP peer of a request that names none.
const PEER: ([u8; 4], u16) = ([192, 0, 2, 1], 40000);

/// What a request with a live session gets from `/` here: Home, whose panels hide what they cannot read. A
/// request with no session gets a redirect instead.
pub(super) const SIGNED_IN: StatusCode = StatusCode::OK;

/// Asserts `response` is what a live session gets from `/` here: Home in the signed-in shell with the user's
/// handle, not the sign-in page an issuer outage answers.
pub(super) async fn signed_in(response: Response) {
    assert_eq!(response.status(), SIGNED_IN);
    let page = body(response).await;
    assert!(page.contains("<h1>Home</h1>"), "{page}");
    assert!(page.contains("Signed in as") && page.contains(HANDLE), "{page}");
}

pub(super) fn app_with(portal: Portal) -> (Router, Arc<Portal>) {
    let portal = Arc::new(portal);
    (
        router(portal.clone()).layer(MockConnectInfo(SocketAddr::from(PEER))),
        portal,
    )
}

pub(super) fn app(issuer: &FakeIssuer) -> (Router, Arc<Portal>) {
    app_with(Portal::new(config_for(&issuer.issuer), Timeouts::DEFAULT).unwrap())
}

pub(super) async fn send(app: &Router, request: Request<Body>) -> Response {
    app.clone().oneshot(request).await.unwrap()
}

/// The value `response` sets the cookie `name` to.
pub(super) fn set_cookie(response: &Response, name: &str) -> Option<String> {
    response.headers().get_all(header::SET_COOKIE).iter().find_map(|value| {
        let value = value.to_str().unwrap();
        value
            .strip_prefix(&format!("{name}="))
            .map(|rest| rest.split(';').next().unwrap().to_string())
    })
}

pub(super) fn location(response: &Response) -> String {
    response.headers()[header::LOCATION].to_str().unwrap().to_string()
}

pub(super) async fn body(response: Response) -> String {
    String::from_utf8(to_bytes(response.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

/// `POST /login` returning to `next`: the pre-login cookie and the issuer's authorize URL.
pub(super) async fn start(app: &Router, next: &str) -> (String, Url) {
    let form = format!(
        "next={}",
        url::form_urlencoded::byte_serialize(next.as_bytes()).collect::<String>()
    );
    let request = Request::post("/login")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form))
        .unwrap();
    let response = send(app, request).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let cookie = set_cookie(&response, LOGIN_COOKIE).expect("pre-login cookie");
    (cookie, Url::parse(&location(&response)).unwrap())
}

/// What the issuer redirects the browser back with: `(code, state)`.
pub(super) async fn authorize(url: &Url) -> (String, String) {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let response = http.get(url.clone()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{url}");
    let back = Url::parse(response.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    assert_eq!(back.path(), config::CALLBACK_PATH);
    let param = |name: &str| {
        back.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
            .unwrap()
    };
    (param("code"), param("state"))
}

pub(super) async fn callback(app: &Router, cookie: &str, code: &str, state: &str) -> Response {
    let uri = format!("/callback?code={code}&state={state}");
    let request = Request::get(uri)
        .header(header::COOKIE, format!("{LOGIN_COOKIE}={cookie}"))
        .body(Body::empty());
    send(app, request.unwrap()).await
}

pub(super) async fn get(app: &Router, path: &str, session: Option<&str>) -> Response {
    let mut request = Request::get(path);
    if let Some(session) = session {
        request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={session}"));
    }
    send(app, request.body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn a_sign_in_lands_on_the_requested_page_with_a_session() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app(&issuer);

    let page = get(&app, "/?tab=files", None).await;
    assert_eq!(page.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&page), "/login?next=%2F%3Ftab%3Dfiles");

    let (cookie, url) = start(&app, "/?tab=files").await;
    for (name, value) in [
        ("scope", "openid"),
        ("code_challenge_method", "S256"),
        ("client_id", "lore-portal"),
    ] {
        assert!(
            url.query_pairs().any(|(k, v)| k == name && v == value),
            "{name} in {url}"
        );
    }
    let (code, state) = authorize(&url).await;
    let response = callback(&app, &cookie, &code, &state).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the finishing sign-in page, not a redirect"
    );
    assert_eq!(
        set_cookie(&response, LOGIN_COOKIE).as_deref(),
        Some(""),
        "the pre-login cookie is cleared"
    );
    let set = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_string());
    let session_header = set
        .filter(|v| v.starts_with(SESSION_COOKIE))
        .collect::<Vec<_>>()
        .join("");
    for flag in ["HttpOnly", "SameSite=Lax", "Path=/", "Secure"] {
        assert!(session_header.contains(flag), "{flag} in {session_header}");
    }
    let session = set_cookie(&response, SESSION_COOKIE).expect("session cookie");
    let stored = portal.sessions.get(&session, Instant::now()).expect("stored session");
    assert_eq!((stored.user_id.as_str(), stored.handle.as_str()), (USER_ID, HANDLE));
    let interim = finishing(response).await;
    assert!(
        interim.contains(r#"<meta http-equiv="refresh" content="0;url=/?tab=files">"#),
        "{interim}"
    );
    assert!(
        interim.contains(r#"<a href="/?tab=files">the page you asked for</a>: <span class="mono">/</span>."#),
        "{interim}"
    );

    let page = get(&app, "/", Some(&session)).await;
    assert_eq!(page.status(), SIGNED_IN);
    assert!(body(page).await.contains(HANDLE));
    assert_eq!(get(&app, "/", Some("forged")).await.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_callback_with_the_wrong_state_is_refused_and_ends_the_sign_in() {
    let issuer = FakeIssuer::start().await;
    let (app, _) = app(&issuer);
    let (cookie, url) = start(&app, "/").await;
    let (code, state) = authorize(&url).await;

    let response = callback(&app, &cookie, &code, "not-the-state").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(set_cookie(&response, SESSION_COOKIE), None);
    let response = callback(&app, &cookie, &code, &state).await;
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "the refused callback took the sign-in"
    );
    assert_eq!(set_cookie(&response, SESSION_COOKIE), None);
}

#[tokio::test]
async fn a_replayed_callback_is_refused() {
    let issuer = FakeIssuer::start().await;
    let (app, _) = app(&issuer);
    let (cookie, url) = start(&app, "/").await;
    let (code, state) = authorize(&url).await;
    assert_eq!(callback(&app, &cookie, &code, &state).await.status(), StatusCode::OK);

    let replay = callback(&app, &cookie, &code, &state).await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
    assert_eq!(set_cookie(&replay, SESSION_COOKIE), None);
    assert!(body(replay).await.contains("This sign-in expired or was already used."));
}

/// A sign-in through an issuer with `faults`, up to the callback's answer.
async fn sign_in_with(faults: Faults, timeouts: Timeouts) -> (Response, Arc<Portal>, FakeIssuer) {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app_with(Portal::new(config_for(&issuer.issuer), timeouts).unwrap());
    let (cookie, url) = start(&app, "/").await;
    let (code, state) = authorize(&url).await;
    issuer.set_faults(faults);
    let response = tokio::time::timeout(Duration::from_secs(30), callback(&app, &cookie, &code, &state)).await;
    (response.expect("bounded"), portal, issuer)
}

#[tokio::test]
async fn an_id_token_failing_any_check_is_refused() {
    let faults = [
        (
            "nonce",
            Faults {
                nonce: Some("another-nonce".into()),
                ..Faults::default()
            },
        ),
        (
            "audience",
            Faults {
                audience: Some("another-client".into()),
                ..Faults::default()
            },
        ),
        (
            "an access token's typ",
            Faults {
                typ: Some("at+jwt".into()),
                ..Faults::default()
            },
        ),
        (
            "issuer",
            Faults {
                issuer: Some("http://127.0.0.1:1/accounts/oidc".into()),
                ..Faults::default()
            },
        ),
        (
            "expired",
            Faults {
                expired: true,
                ..Faults::default()
            },
        ),
        (
            "unknown kid",
            Faults {
                kid: Some("another-key".into()),
                ..Faults::default()
            },
        ),
        (
            "empty sub",
            Faults {
                sub: Some(String::new()),
                ..Faults::default()
            },
        ),
    ];
    for (name, fault) in faults {
        let (response, portal, _issuer) = sign_in_with(fault, Timeouts::DEFAULT).await;
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY, "{name}");
        assert_eq!(set_cookie(&response, SESSION_COOKIE), None, "{name}");
        assert_eq!(portal.sessions.len(), 0, "{name}");
    }
}

#[tokio::test]
async fn a_token_endpoint_outage_is_the_retry_page() {
    for error in [Some("temporarily_unavailable"), None] {
        let fault = Faults {
            token_status: Some((StatusCode::SERVICE_UNAVAILABLE, error)),
            ..Faults::default()
        };
        let (response, portal, _issuer) = sign_in_with(fault, Timeouts::DEFAULT).await;
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "OAuth error: {error:?}"
        );
        assert_eq!(portal.sessions.len(), 0);
        assert!(body(response).await.contains("Swarog is unreachable."));
    }
}

#[tokio::test]
async fn a_token_endpoint_that_never_answers_times_out_to_the_retry_page() {
    let timeouts = Timeouts {
        connect: Duration::from_secs(5),
        request: Duration::from_millis(300),
    };
    let (response, portal, _issuer) = sign_in_with(
        Faults {
            token_stall: true,
            ..Faults::default()
        },
        timeouts,
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(portal.sessions.len(), 0);
    assert!(body(response).await.contains("Swarog did not answer in time."));
}

#[tokio::test]
async fn an_extreme_expires_in_is_cut_to_the_longest_token_lifetime() {
    let fault = Faults {
        expires_in: Some(u64::MAX),
        ..Faults::default()
    };
    let (response, portal, _issuer) = sign_in_with(fault, Timeouts::DEFAULT).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(portal.sessions.len(), 1);
    let now = Instant::now();
    assert!(deadline(now, u64::MAX) == Some(now + MAX_TOKEN_LIFETIME));
}

#[tokio::test]
async fn the_pre_login_map_stays_at_its_cap_and_the_newest_sign_in_completes() {
    let issuer = FakeIssuer::start().await;
    let portal = Portal::new(config_for(&issuer.issuer), Timeouts::DEFAULT).unwrap();
    let (app, portal) = app_with(Portal {
        logins: Capped::new(3),
        ..portal
    });
    let mut last = None;
    for _ in 0..10 {
        last = Some(start(&app, "/").await);
        assert!(portal.logins.len() <= 3);
    }
    assert_eq!(portal.logins.len(), 3);
    let (cookie, url) = last.unwrap();
    let (code, state) = authorize(&url).await;
    assert_eq!(callback(&app, &cookie, &code, &state).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_issuer_that_never_answers_times_out_to_the_retry_page() {
    let (url, _silent) = silent_issuer().await;
    let timeouts = Timeouts {
        connect: Duration::from_secs(5),
        request: Duration::from_millis(300),
    };
    let (app, portal) = app_with(Portal::new(config_for(&url), timeouts).unwrap());
    let request = Request::post("/login")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("next=%2F"))
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(30), send(&app, request))
        .await
        .expect("bounded");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(portal.logins.len(), 0);
    let page = body(response).await;
    assert!(page.contains("Swarog did not answer in time."), "{page}");
    assert!(page.contains(r#"login?next=%2F""#), "{page}");
}

#[test]
fn only_a_local_path_is_a_return_target() {
    assert_eq!(safe_return_to(Some("/repos/x?tab=files")), "/repos/x?tab=files");
    for unsafe_target in [
        None,
        Some(""),
        Some("https://evil.example/"),
        Some("//evil.example/"),
        Some("/\\evil"),
    ] {
        assert_eq!(safe_return_to(unsafe_target), "/", "{unsafe_target:?}");
    }
}

/// `POST /login` from `peer` with these `X-Forwarded-For` lines.
async fn start_from(app: &Router, peer: &str, forwarded: &[&str]) -> Response {
    let mut request = Request::post("/login").header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    for line in forwarded {
        request = request.header("x-forwarded-for", *line);
    }
    let mut request = request.body(Body::from("next=%2F")).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    send(app, request).await
}

/// A portal whose issuer is `issuer`, with `trusted_proxies` and a limiter of `burst` sign-ins
/// that never refills.
fn limited(issuer: &FakeIssuer, trusted_proxies: Option<&str>, burst: u32) -> (Router, Arc<Portal>) {
    let mut vars = complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    if let Some(list) = trusted_proxies {
        vars.insert(config::TRUSTED_PROXIES, list.to_string());
    }
    let portal = Portal::new(load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    app_with(Portal {
        login_limiter: Limiter::new(0.0, burst, 16),
        ..portal
    })
}

#[tokio::test]
async fn a_client_over_its_sign_in_limit_gets_429_and_stores_nothing() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = limited(&issuer, None, 2);
    for _ in 0..2 {
        assert_eq!(
            start_from(&app, "203.0.113.9:5000", &[]).await.status(),
            StatusCode::SEE_OTHER
        );
    }
    assert_eq!(portal.logins.len(), 2);

    let response = start_from(&app, "203.0.113.9:5001", &[]).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    assert_eq!(set_cookie(&response, LOGIN_COOKIE), None, "no pre-login cookie");
    assert!(body(response).await.contains("Too many sign-in attempts"));
    assert_eq!(portal.logins.len(), 2, "no pre-login entry was stored");
    assert_eq!(
        start_from(&app, "203.0.113.10:5000", &[]).await.status(),
        StatusCode::SEE_OTHER,
        "another peer"
    );
}

#[tokio::test]
async fn forwarded_for_is_ignored_from_an_untrusted_peer() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = limited(&issuer, Some("10.0.0.0/8"), 1);
    assert_eq!(
        start_from(&app, "203.0.113.9:5000", &["198.51.100.1"]).await.status(),
        StatusCode::SEE_OTHER
    );
    let spoofed = start_from(&app, "203.0.113.9:5000", &["198.51.100.2"]).await;
    assert_eq!(
        spoofed.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "the peer is the client, whatever the header says"
    );
    assert_eq!(portal.logins.len(), 1);
}

#[tokio::test]
async fn forwarded_for_names_the_client_behind_a_trusted_proxy() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = limited(&issuer, Some("10.0.0.0/8, 192.0.2.7"), 1);
    for client in ["198.51.100.1", "198.51.100.2"] {
        let response = start_from(&app, "10.1.2.3:5000", &[client]).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{client} has its own limit");
    }
    let spoofed_left = start_from(&app, "192.0.2.7:5000", &["198.51.100.2, 198.51.100.1"]).await;
    assert_eq!(
        spoofed_left.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "the proxy's rightmost hop is the client"
    );
    assert_eq!(portal.logins.len(), 2);
}

#[tokio::test]
async fn each_visitor_reaches_the_issuer_and_the_gateway_as_its_own_forwarded_for() {
    let issuer = FakeIssuer::start().await;
    let fake_gateway = FakeGateway::over(&FakeLore::default());
    let mut vars = complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::GATEWAY_URL, format!("http://{}", fake_gateway.serve().await));
    vars.insert(config::TRUSTED_PROXIES, "10.0.0.0/8".to_string());
    let (app, portal) = app_with(Portal::new(load(&vars).unwrap(), Timeouts::DEFAULT).unwrap());
    let visitors = [
        ("10.1.2.3:5000", "198.51.100.1", "198.51.100.1"),
        ("203.0.113.9:5000", "198.51.100.2", "203.0.113.9"),
    ];
    for (peer, browser_forwarded, visitor) in visitors {
        issuer.take_forwarded();
        fake_gateway.state.lock().unwrap().calls.clear();
        let started = start_from(&app, peer, &[browser_forwarded]).await;
        assert_eq!(started.status(), StatusCode::SEE_OTHER);
        let cookie = set_cookie(&started, LOGIN_COOKIE).expect("pre-login cookie");
        let (code, state) = authorize(&Url::parse(&location(&started)).unwrap()).await;
        let mut request = Request::get(format!("/callback?code={code}&state={state}"))
            .header(header::COOKIE, format!("{LOGIN_COOKIE}={cookie}"))
            .header("x-forwarded-for", browser_forwarded)
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        assert_eq!(send(&app, request).await.status(), StatusCode::OK);

        let at_issuer = issuer.take_forwarded();
        assert!(!at_issuer.is_empty(), "{peer}: the sign-in called the issuer");
        assert!(
            at_issuer.iter().all(|f| f.as_deref() == Some(visitor)),
            "{peer}: {at_issuer:?}"
        );
        let at_gateway: Vec<Option<String>> = fake_gateway.calls().into_iter().map(|c| c.forwarded_for).collect();
        assert!(!at_gateway.is_empty(), "{peer}: the sign-in called the gateway");
        assert!(
            at_gateway.iter().all(|f| f.as_deref() == Some(visitor)),
            "{peer}: {at_gateway:?}"
        );
    }

    let _ = portal.issuer.refresh(&portal.config, "outside-any-request").await;
    assert_eq!(
        issuer.take_forwarded(),
        [None],
        "a call outside a request names no visitor"
    );
}

/// The finishing sign-in page `response` answers: the shared parts every one shows (state, handle,
/// no script but boot.js, which applies the theme), checked here; its body with minijinja's escaped slashes read back as `/`.
async fn finishing(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    let page = body(response).await.replace("&#x2f;", "/");
    assert!(
        page.contains(r#"<div class="state-title">Finishing sign-in</div>"#),
        "{page}"
    );
    assert!(
        page.contains("Verifying your Swarog session and loading your repositories."),
        "{page}"
    );
    assert_eq!(page.matches(r#"<div class="sk""#).count(), 2, "{page}");
    assert!(
        page.contains(&format!(
            r#"Signed in as <span class="mono">{HANDLE}</span>. You will land on "#
        )),
        "{page}"
    );
    let lower = page.to_ascii_lowercase();
    assert_eq!(
        lower.matches("<script").count(),
        1,
        "one script on the finishing page: {page}"
    );
    assert!(
        lower.contains(r#"<script src="/assets/boot.js"></script>"#),
        "boot.js applies the theme: {page}"
    );
    page
}

/// A full sign-in returning to `next`, up to the callback's answer.
async fn sign_in_to(next: &str) -> Response {
    let issuer = FakeIssuer::start().await;
    let (app, _) = app(&issuer);
    let (cookie, url) = start(&app, next).await;
    let (code, state) = authorize(&url).await;
    callback(&app, &cookie, &code, &state).await
}

#[tokio::test]
async fn the_finishing_page_names_a_plain_path_and_hides_a_repository_id() {
    let response = sign_in_to("/merge-requests?state=open").await;
    assert!(
        set_cookie(&response, SESSION_COOKIE).is_some(),
        "the session cookie is set"
    );
    assert_eq!(
        set_cookie(&response, LOGIN_COOKIE).as_deref(),
        Some(""),
        "the pre-login cookie is cleared"
    );
    let page = finishing(response).await;
    assert!(page.contains(r#"content="0;url=/merge-requests?state=open""#), "{page}");
    assert!(
        page.contains(r#"the page you asked for</a>: <span class="mono">/merge-requests</span>."#),
        "{page}"
    );

    let id = "0123456789abcdef0123456789abcdef";
    let page = finishing(sign_in_to(&format!("/r/{id}/tree/main/art")).await).await;
    assert!(
        page.contains(&format!(r#"content="0;url=/r/{id}/tree/main/art""#)),
        "{page}"
    );
    assert!(
        page.contains(&format!(
            r#"<a href="/r/{id}/tree/main/art">the page you asked for</a>."#
        )),
        "{page}"
    );
    assert!(
        !page.contains(r#"</a>: <span class="mono">"#),
        "no target for a repository page: {page}"
    );
}

#[tokio::test]
async fn the_finishing_page_escapes_the_return_target() {
    let page = finishing(sign_in_to(r#"/locks?q="><script>x</script>"#).await).await;
    assert!(
        page.contains(r#"content="0;url=/locks?q=&quot;&gt;&lt;script&gt;x&lt;/script&gt;""#),
        "{page}"
    );
}

#[test]
fn a_landing_target_is_the_path_unless_it_is_a_repository_page() {
    assert_eq!(landing("/"), Some("/"));
    assert_eq!(landing("/locks?mine=1#top"), Some("/locks"));
    assert_eq!(landing("/repositories"), Some("/repositories"));
    for repository in ["/r", "/r/abc", "/r/abc/mr/7?tab=files"] {
        assert_eq!(landing(repository), None, "{repository}");
    }
}

#[tokio::test]
async fn the_sign_in_heading_uses_the_display_name_then_the_deployment_name() {
    let mut vars = complete();
    vars.insert(config::DEPLOYMENT_NAME, "emberline-prod".to_string());
    let deployment = Portal::new(load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    vars.insert(config::DISPLAY_NAME, " Emberline ".to_string());
    let display = Portal::new(load(&vars).unwrap(), Timeouts::DEFAULT).unwrap();
    for (portal, h1) in [(display, "Emberline"), (deployment, "emberline-prod")] {
        let page = portal.views.sign_in(&portal.config, None, None, "/").unwrap();
        assert!(
            page.contains(&format!(r#"margin: 0 0 6px">Sign in to {h1}</h1>"#)),
            "{page}"
        );
        assert!(
            page.contains(r#"font-size: 11px">emberline-prod</div>"#),
            "the brand line keeps the deployment: {page}"
        );
    }
}

#[tokio::test]
async fn a_sign_in_page_that_does_not_render_is_the_failed_page_with_its_500_and_request_id() {
    let issuer = FakeIssuer::start().await;
    let mut portal = Portal::new(config_for(&issuer.issuer), Timeouts::DEFAULT).unwrap();
    portal.views = portal.views.without("sign-in.html");
    let (app, _portal) = app_with(portal);
    let response = get(&app, "/login", None).await;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let id = response.headers()["x-request-id"].to_str().unwrap().to_string();
    let page = body(response).await;
    assert!(page.contains("Could not load this page"), "{page}");
    assert!(
        page.contains(r#"The request failed with <span class="mono">500</span>."#),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"Request id <span class="mono">req:{id}</span>."#)),
        "{page}"
    );
    assert!(
        page.contains(&crate::browse_pages::tests::retry_button("/login")),
        "{page}"
    );
}

#[tokio::test]
async fn a_failed_sign_in_names_its_status_code_and_the_request_id_of_its_response() {
    let fault = Faults {
        token_status: Some((StatusCode::SERVICE_UNAVAILABLE, None)),
        ..Faults::default()
    };
    let (response, _portal, _issuer) = sign_in_with(fault, Timeouts::DEFAULT).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let id = response.headers()["x-request-id"].to_str().unwrap().to_string();
    let page = body(response).await;
    assert!(
        page.contains(r#"The request failed with <span class="mono">503</span>."#),
        "{page}"
    );
    assert!(
        page.contains(&format!(r#"Request id <span class="mono">req:{id}</span>."#)),
        "{page}"
    );
    assert!(page.contains(">Try again</a>"), "{page}");

    // A refused sign-in (4xx) names neither.
    let fault = Faults {
        token_status: Some((StatusCode::BAD_REQUEST, Some("invalid_grant"))),
        ..Faults::default()
    };
    let (response, _portal, _issuer) = sign_in_with(fault, Timeouts::DEFAULT).await;
    assert!(response.status().is_client_error(), "{}", response.status());
    let page = body(response).await;
    assert!(
        page.contains("Sign-in failed") && !page.contains("Request id"),
        "{page}"
    );
}

async fn app_with_gateway(issuer: &FakeIssuer, gateway: &FakeGateway) -> (Router, Arc<Portal>) {
    let mut vars = complete();
    vars.insert(config::ISSUER, issuer.issuer.to_string());
    vars.insert(config::GATEWAY_URL, format!("http://{}", gateway.serve().await));
    app_with(Portal::new(load(&vars).expect("config"), Timeouts::DEFAULT).unwrap())
}

#[tokio::test]
async fn callback_hydrates_profile_and_captures_sid_for_two_line_sidebar() {
    let issuer = FakeIssuer::start().await;
    let fake_gateway = FakeGateway::over(&FakeLore::default());
    {
        let mut state = fake_gateway.state.lock().unwrap();
        state.profile.profile_name = Some("Aiko Tanaka".to_string());
        state.profile.show_profile_name = true;
    }
    let (app, portal) = app_with_gateway(&issuer, &fake_gateway).await;

    let (cookie, url) = start(&app, "/").await;
    let (code, state) = authorize(&url).await;
    let response = callback(&app, &cookie, &code, &state).await;
    assert_eq!(response.status(), StatusCode::OK);
    let session_id = set_cookie(&response, SESSION_COOKIE).expect("session cookie");

    let stored = portal
        .sessions
        .get(&session_id, Instant::now())
        .expect("stored session");
    assert_eq!(stored.sid.as_deref(), Some(SESSION_ID));
    assert_eq!(
        stored.profile_cache(),
        Some(ProfileCache {
            profile_name: Some("Aiko Tanaka".to_string()),
            show_profile_name: true
        })
    );

    let home = get(&app, "/", Some(&session_id)).await;
    assert_eq!(home.status(), StatusCode::OK);
    let html = body(home).await;
    assert!(html.contains(r#"<a class="me" href="/profile">"#), "{html}");
    assert!(html.contains("<div><b>Aiko Tanaka</b></div>"), "{html}");
    assert!(
        html.contains(&format!(
            r#"<div class="dim mono" style="font-size: 11px">{HANDLE}</div>"#
        )),
        "{html}"
    );
    assert!(
        html.contains(r#"<a class="menu-item" role="menuitem" href="/profile">Profile and devices</a>"#),
        "{html}"
    );
}

#[tokio::test]
async fn callback_falls_back_to_empty_profile_on_gateway_outage_or_timeout() {
    let issuer = FakeIssuer::start().await;
    issuer.set_faults(Faults {
        omit_sid: true,
        ..Faults::default()
    });
    let fake_gateway = FakeGateway::over(&FakeLore::default());
    fake_gateway.state.lock().unwrap().profile.me_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let (app, portal) = app_with_gateway(&issuer, &fake_gateway).await;

    let (cookie, url) = start(&app, "/").await;
    let (code, state) = authorize(&url).await;
    let response = callback(&app, &cookie, &code, &state).await;
    assert_eq!(response.status(), StatusCode::OK);
    let session_id = set_cookie(&response, SESSION_COOKIE).expect("session cookie");
    let stored = portal
        .sessions
        .get(&session_id, Instant::now())
        .expect("stored session");
    assert_eq!(stored.sid, None);
    assert_eq!(stored.profile_cache(), None);

    // Timeout fallback: a stalled accounts.me call is bounded by COUNT_BUDGET and never fails sign-in.
    {
        let mut state = fake_gateway.state.lock().unwrap();
        state.profile.me_status = None;
        state.profile.me_delay = Some(COUNT_BUDGET + Duration::from_secs(3));
    }
    let (cookie2, url2) = start(&app, "/").await;
    let (code2, state2) = authorize(&url2).await;
    let response2 = tokio::time::timeout(
        COUNT_BUDGET + Duration::from_secs(2),
        callback(&app, &cookie2, &code2, &state2),
    )
    .await
    .expect("callback must bound accounts.me hydration");
    assert_eq!(response2.status(), StatusCode::OK);
    let session_id2 = set_cookie(&response2, SESSION_COOKIE).expect("session cookie");
    assert_eq!(
        portal
            .sessions
            .get(&session_id2, Instant::now())
            .unwrap()
            .profile_cache(),
        None
    );
}
