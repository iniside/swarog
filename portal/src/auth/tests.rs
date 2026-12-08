//! Sign-in against the in-process fake issuer: the code flow end to end, and each way a
//! callback or an ID token is refused.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use tower::ServiceExt as _;
use url::Url;

use super::routes::safe_return_to;
use super::{deadline, Timeouts, MAX_TOKEN_LIFETIME};
use crate::config::{self, Config};
use crate::fake_issuer::{silent_issuer, FakeIssuer, Faults, HANDLE};
use crate::session::{Capped, LOGIN_COOKIE, SESSION_COOKIE};
use crate::tests::{complete, load};
use crate::{router, Portal};

pub(super) fn config_for(issuer: &Url) -> Config {
    let mut vars = complete();
    vars.insert(config::ISSUER, issuer.to_string());
    load(&vars).expect("config")
}

pub(super) fn app_with(portal: Portal) -> (Router, Arc<Portal>) {
    let portal = Arc::new(portal);
    (router(portal.clone()), portal)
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
        value.strip_prefix(&format!("{name}=")).map(|rest| rest.split(';').next().unwrap().to_string())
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
    let form = format!("next={}", url::form_urlencoded::byte_serialize(next.as_bytes()).collect::<String>());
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
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let response = http.get(url.clone()).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{url}");
    let back = Url::parse(response.headers()[header::LOCATION].to_str().unwrap()).unwrap();
    assert_eq!(back.path(), config::CALLBACK_PATH);
    let param = |name: &str| back.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned()).unwrap();
    (param("code"), param("state"))
}

pub(super) async fn callback(app: &Router, cookie: &str, code: &str, state: &str) -> Response {
    let uri = format!("/callback?code={code}&state={state}");
    let request = Request::get(uri).header(header::COOKIE, format!("{LOGIN_COOKIE}={cookie}")).body(Body::empty());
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
    let (app, _) = app(&issuer);

    let page = get(&app, "/?tab=files", None).await;
    assert_eq!(page.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&page), "/login?next=%2F%3Ftab%3Dfiles");

    let (cookie, url) = start(&app, "/?tab=files").await;
    for (name, value) in [("scope", "openid"), ("code_challenge_method", "S256"), ("client_id", "lore-portal")] {
        assert!(url.query_pairs().any(|(k, v)| k == name && v == value), "{name} in {url}");
    }
    let (code, state) = authorize(&url).await;
    let response = callback(&app, &cookie, &code, &state).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/?tab=files");
    assert_eq!(set_cookie(&response, LOGIN_COOKIE).as_deref(), Some(""), "the pre-login cookie is cleared");
    let set = response.headers().get_all(header::SET_COOKIE).iter().map(|v| v.to_str().unwrap().to_string());
    let session_header = set.filter(|v| v.starts_with(SESSION_COOKIE)).collect::<Vec<_>>().join("");
    for flag in ["HttpOnly", "SameSite=Lax", "Path=/", "Secure"] {
        assert!(session_header.contains(flag), "{flag} in {session_header}");
    }
    let session = set_cookie(&response, SESSION_COOKIE).expect("session cookie");

    let page = get(&app, "/", Some(&session)).await;
    assert_eq!(page.status(), StatusCode::OK);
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
    assert_eq!(response.status(), StatusCode::BAD_REQUEST, "the refused callback took the sign-in");
    assert_eq!(set_cookie(&response, SESSION_COOKIE), None);
}

#[tokio::test]
async fn a_replayed_callback_is_refused() {
    let issuer = FakeIssuer::start().await;
    let (app, _) = app(&issuer);
    let (cookie, url) = start(&app, "/").await;
    let (code, state) = authorize(&url).await;
    assert_eq!(callback(&app, &cookie, &code, &state).await.status(), StatusCode::SEE_OTHER);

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
        ("nonce", Faults { nonce: Some("another-nonce".into()), ..Faults::default() }),
        ("audience", Faults { audience: Some("another-client".into()), ..Faults::default() }),
        ("an access token's typ", Faults { typ: Some("at+jwt".into()), ..Faults::default() }),
        ("issuer", Faults { issuer: Some("http://127.0.0.1:1/accounts/oidc".into()), ..Faults::default() }),
        ("expired", Faults { expired: true, ..Faults::default() }),
        ("unknown kid", Faults { kid: Some("another-key".into()), ..Faults::default() }),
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
    for json in [true, false] {
        let fault = Faults { token_status: Some((StatusCode::SERVICE_UNAVAILABLE, json)), ..Faults::default() };
        let (response, portal, _issuer) = sign_in_with(fault, Timeouts::DEFAULT).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "json body: {json}");
        assert_eq!(portal.sessions.len(), 0);
        assert!(body(response).await.contains("Swarog is unreachable."));
    }
}

#[tokio::test]
async fn a_token_endpoint_that_never_answers_times_out_to_the_retry_page() {
    let timeouts = Timeouts { connect: Duration::from_secs(5), request: Duration::from_millis(300) };
    let (response, portal, _issuer) = sign_in_with(Faults { token_stall: true, ..Faults::default() }, timeouts).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(portal.sessions.len(), 0);
    assert!(body(response).await.contains("Swarog did not answer in time."));
}

#[tokio::test]
async fn an_extreme_expires_in_is_cut_to_the_longest_token_lifetime() {
    let fault = Faults { expires_in: Some(u64::MAX), ..Faults::default() };
    let (response, portal, _issuer) = sign_in_with(fault, Timeouts::DEFAULT).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(portal.sessions.len(), 1);
    let now = Instant::now();
    assert!(deadline(now, u64::MAX) == Some(now + MAX_TOKEN_LIFETIME));
}

#[tokio::test]
async fn the_pre_login_map_stays_at_its_cap_and_the_newest_sign_in_completes() {
    let issuer = FakeIssuer::start().await;
    let portal = Portal::new(config_for(&issuer.issuer), Timeouts::DEFAULT).unwrap();
    let (app, portal) = app_with(Portal { logins: Capped::new(3), ..portal });
    let mut last = None;
    for _ in 0..10 {
        last = Some(start(&app, "/").await);
        assert!(portal.logins.len() <= 3);
    }
    assert_eq!(portal.logins.len(), 3);
    let (cookie, url) = last.unwrap();
    let (code, state) = authorize(&url).await;
    assert_eq!(callback(&app, &cookie, &code, &state).await.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn an_issuer_that_never_answers_times_out_to_the_retry_page() {
    let (url, _silent) = silent_issuer().await;
    let timeouts = Timeouts { connect: Duration::from_secs(5), request: Duration::from_millis(300) };
    let (app, portal) = app_with(Portal::new(config_for(&url), timeouts).unwrap());
    let request = Request::post("/login")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("next=%2F"))
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(30), send(&app, request)).await.expect("bounded");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(portal.logins.len(), 0);
    let page = body(response).await;
    assert!(page.contains("Swarog did not answer in time."), "{page}");
    assert!(page.contains(r#"login?next=%2F""#), "{page}");
}

#[test]
fn only_a_local_path_is_a_return_target() {
    assert_eq!(safe_return_to(Some("/repos/x?tab=files")), "/repos/x?tab=files");
    for unsafe_target in [None, Some(""), Some("https://evil.example/"), Some("//evil.example/"), Some("/\\evil")] {
        assert_eq!(safe_return_to(unsafe_target), "/", "{unsafe_target:?}");
    }
}
