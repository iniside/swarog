//! The hosted browser pages under `/accounts/oidc`: the email-and-password sign-in form
//! with "Continue with Epic" and "Continue with Google", each shown when that provider's
//! web OAuth is configured, the signed-in landing page and logout. A successful sign-in mints a browser session (`session.rs`), never a
//! user bearer. The OIDC authorization endpoint (`authorize.rs`) issues codes to a signed-in browser,
//! the token endpoint (`token.rs`) exchanges them and the revocation endpoint (`revoke.rs`) ends a client's tokens.
//! The device authorization endpoint (`device.rs`) issues the code pairs a device polls `/token` with, and
//! its approval pages let a signed-in browser approve or deny one.

pub(crate) mod authorize;
pub(crate) mod device;
pub(crate) mod revoke;
pub(crate) mod session;
pub(crate) mod shop;
pub(crate) mod token;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::epic_oauth::{self, EpicOAuth};
use crate::oauth_flow::{self, Intent, OAuthFlow};
use crate::secret::ct_eq;
use crate::{normalize_email, Service};

pub(crate) const PREFIX: &str = "/accounts/oidc";
pub(crate) const LANDING: &str = "/accounts/oidc/";
pub(crate) const LOGIN: &str = "/accounts/oidc/login";
pub(crate) const SESSION_COOKIE: &str = "swarog_session";
pub(crate) const LOGIN_CSRF_COOKIE: &str = "swarog_login_csrf";
const LOGIN_CSRF_MAX_AGE_SECS: u32 = 600;
pub(crate) const MAX_RETURN_TO_BYTES: usize = 2048;
const GENERIC_LOGIN_ERROR: &str = "Invalid email or password.";
const EXPIRED_FORM_ERROR: &str = "The sign-in form expired. Please try again.";
const BUSY_ERROR: &str = "Sign-in is busy. Please try again in a moment.";
const EPIC_ERROR: &str = "Sign-in with Epic failed. Please try again.";
const GOOGLE_ERROR: &str = "Sign-in with Google failed. Please try again.";

const TOKENS_CSS: &str = include_str!("../../../../UILayout/design-system/tokens.css");
const BUNDLE_CSS: &str = include_str!("../../../../UILayout/design-system/components/bundle.css");
const FONTS_CSS: &str = include_str!("../../../../UILayout/design-system/fonts.css");
const INTER_REGULAR: &[u8] = include_bytes!("../../../../UILayout/design-system/fonts/Inter-Regular.woff2");
const INTER_MEDIUM: &[u8] = include_bytes!("../../../../UILayout/design-system/fonts/Inter-Medium.woff2");
const INTER_BOLD: &[u8] = include_bytes!("../../../../UILayout/design-system/fonts/Inter-Bold.woff2");
const BASE_TMPL: &str = include_str!("templates/base.html.tmpl");
const LOGIN_TMPL: &str = include_str!("templates/login.html.tmpl");
const LANDING_TMPL: &str = include_str!("templates/landing.html.tmpl");
const ERROR_TMPL: &str = include_str!("templates/error.html.tmpl");
const DEVICE_BASE_TMPL: &str = include_str!("templates/device_base.html.tmpl");
const DEVICE_ENTER_TMPL: &str = include_str!("templates/device_enter.html.tmpl");
const DEVICE_CONFIRM_TMPL: &str = include_str!("templates/device_confirm.html.tmpl");
const DEVICE_RESULT_TMPL: &str = include_str!("templates/device_result.html.tmpl");

/// The one `Secure` rule for every accounts cookie: ON unless `ACCOUNTS_COOKIE_SECURE` is
/// explicitly falsy (`0`/`false`/`off`, case-insensitive).
pub(crate) fn cookie_secure_from_env() -> bool {
    !matches!(
        std::env::var("ACCOUNTS_COOKIE_SECURE"),
        Ok(v) if v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off")
    )
}

/// An accounts cookie scoped to the hosted pages.
pub(crate) fn cookie(secure: bool, name: &str, value: &str, same_site: &str, max_age: u64) -> HeaderValue {
    cookie_at(PREFIX, secure, name, value, same_site, max_age)
}

/// An accounts cookie scoped to `path`.
fn cookie_at(path: &str, secure: bool, name: &str, value: &str, same_site: &str, max_age: u64) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{name}={value}; HttpOnly; SameSite={same_site}; Path={path}; Max-Age={max_age}{secure}"
    ))
    .expect("cookie value is ASCII")
}

/// The `swarog_session` cookie carrying a browser session token.
pub(crate) fn session_cookie(secure: bool, token: &str) -> HeaderValue {
    let max_age = u64::from(session::BROWSER_SESSION_TTL_HOURS.unsigned_abs()) * 3600;
    cookie(secure, SESSION_COOKIE, token, "Lax", max_age)
}

/// The one per-IP sign-in bucket: the hosted form POSTs and the JSON Epic start check it
/// first, and the OIDC token and device endpoints charge it only for a failure, keyed by the
/// client address behind `TRUSTED_PROXY_CIDRS`.
pub(crate) struct LoginLimiter {
    limiter: Arc<httpmw::IpLimiter>,
    trusted: Vec<ipnet::IpNet>,
}

impl LoginLimiter {
    pub(crate) fn new(limiter: Arc<httpmw::IpLimiter>, trusted: Vec<ipnet::IpNet>) -> Arc<LoginLimiter> {
        Arc::new(LoginLimiter { limiter, trusted })
    }

    pub(crate) fn client_ip(&self, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
        httpmw::client_ip(peer.ip(), headers, &self.trusted)
    }

    /// Takes a token from the request's client bucket; `false` is answered with 429.
    pub(crate) fn allow(&self, peer: SocketAddr, headers: &HeaderMap) -> bool {
        self.limiter.allow(self.client_ip(peer, headers))
    }

    /// Whether the request's client bucket is empty, spending nothing: the OIDC token and device
    /// endpoints answer it with 429 before any work and [`LoginLimiter::charge`] only a failure.
    pub(crate) fn exhausted(&self, peer: SocketAddr, headers: &HeaderMap) -> bool {
        !self.limiter.would_allow(self.client_ip(peer, headers))
    }

    /// Takes a token for a failed client authentication or grant.
    pub(crate) fn charge(&self, peer: SocketAddr, headers: &HeaderMap) {
        self.limiter.allow(self.client_ip(peer, headers));
    }
}

/// The web OAuth flows the sign-in form starts, each `Some` when that provider is configured.
#[derive(Default)]
pub(crate) struct Flows {
    pub(crate) epic: Option<Arc<EpicOAuth>>,
    pub(crate) google: Option<Arc<OAuthFlow>>,
}

/// What the hosted pages share: the service, the templates, the per-IP login limiter and
/// the configured web OAuth flows.
pub(crate) struct Web {
    svc: Arc<Service>,
    env: minijinja::Environment<'static>,
    cookie_secure: bool,
    limiter: Arc<LoginLimiter>,
    flows: Flows,
}

impl Web {
    pub(crate) fn new(
        svc: Arc<Service>,
        cookie_secure: bool,
        limiter: Arc<LoginLimiter>,
        flows: Flows,
    ) -> anyhow::Result<Web> {
        let mut env = minijinja::Environment::new();
        for (name, source) in [
            ("base.html", BASE_TMPL),
            ("login.html", LOGIN_TMPL),
            ("landing.html", LANDING_TMPL),
            ("error.html", ERROR_TMPL),
            ("device_base.html", DEVICE_BASE_TMPL),
            ("device_enter.html", DEVICE_ENTER_TMPL),
            ("device_confirm.html", DEVICE_CONFIRM_TMPL),
            ("device_result.html", DEVICE_RESULT_TMPL),
        ] {
            env.add_template(name, source)?;
        }
        Ok(Web {
            svc,
            env,
            cookie_secure,
            limiter,
            flows,
        })
    }

    /// The per-IP sign-in limiter both form POSTs check first: `Some` is the 429 form.
    fn limited(&self, peer: SocketAddr, headers: &HeaderMap, jar: &CookieJar, return_to: &str) -> Option<Response> {
        if self.limiter.allow(peer, headers) {
            return None;
        }
        let mut resp = self.render_login(jar, StatusCode::TOO_MANY_REQUESTS, BUSY_ERROR, return_to);
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        Some(resp)
    }

    fn render(&self, name: &str, status: StatusCode, view: impl Serialize) -> Response {
        match self.env.get_template(name).and_then(|t| t.render(view)) {
            Ok(html) => (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response(),
            Err(e) => {
                tracing::error!(err = %e, template = name, "accounts page render failed");
                (StatusCode::INTERNAL_SERVER_ERROR, "render failed").into_response()
            }
        }
    }

    /// The sign-in form with a login-CSRF token: the browser's current one when it is
    /// well formed, so two open tabs share it, else a fresh one. Either way the cookie is
    /// set on the response, so its `Max-Age` runs from the form the browser now shows.
    fn render_login(&self, jar: &CookieJar, status: StatusCode, error: &str, return_to: &str) -> Response {
        let existing = jar
            .get(LOGIN_CSRF_COOKIE)
            .map(|c| c.value())
            .filter(|v| well_formed_token(v));
        let csrf = existing.map_or_else(crate::store::new_token, str::to_string);
        let view = LoginView {
            error,
            csrf: &csrf,
            return_to,
            epic: self.flows.epic.is_some(),
            google: self.flows.google.is_some(),
        };
        let mut resp = self.render("login.html", status, view);
        resp.headers_mut()
            .append(header::SET_COOKIE, self.login_csrf_cookie(&csrf));
        resp
    }

    fn cookie(&self, name: &str, value: &str, same_site: &str, max_age: u64) -> HeaderValue {
        cookie(self.cookie_secure, name, value, same_site, max_age)
    }

    fn login_csrf_cookie(&self, token: &str) -> HeaderValue {
        self.cookie(LOGIN_CSRF_COOKIE, token, "Strict", u64::from(LOGIN_CSRF_MAX_AGE_SECS))
    }

    fn session_cookie(&self, token: &str) -> HeaderValue {
        session_cookie(self.cookie_secure, token)
    }

    /// The signed-in browser behind the request's session cookie, if any.
    async fn signed_in(&self, jar: &CookieJar) -> Result<Option<session::BrowserSession>, sqlx::Error> {
        let Some(token) = jar.get(SESSION_COOKIE).map(|c| c.value().to_string()) else {
            return Ok(None);
        };
        self.svc.store.browser_session(&token).await
    }
}

#[derive(Serialize)]
struct LoginView<'a> {
    error: &'a str,
    csrf: &'a str,
    return_to: &'a str,
    epic: bool,
    google: bool,
}

#[derive(Serialize)]
struct LandingView<'a> {
    handle: &'a str,
    csrf: &'a str,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LoginQuery {
    return_to: Option<String>,
    epic: Option<String>,
    google: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LoginForm {
    email: String,
    password: String,
    csrf: String,
    return_to: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StartForm {
    csrf: String,
    return_to: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LogoutForm {
    csrf: String,
}

/// The hosted browser surface `init` mounts: the hosted pages, Epic's start and callback when
/// its flow is given, Google's browser callback when its flow is given. Nothing wraps the
/// merge, but each callback router carries the pages' security headers; Google's callback
/// draws nothing from `limiter`.
pub(crate) fn hosted_browser_router(
    svc: Arc<Service>,
    cookie_secure: bool,
    limiter: Arc<LoginLimiter>,
    flows: Flows,
) -> anyhow::Result<Router> {
    let mut app = Router::new();
    if let Some(epic) = &flows.epic {
        app = app.merge(with_security_headers(epic_oauth::router(
            epic.clone(),
            svc.clone(),
            limiter.clone(),
        )));
    }
    if let Some(google) = &flows.google {
        app = app.merge(with_security_headers(oauth_flow::browser_router(
            google.clone(),
            svc.clone(),
        )));
    }
    let hosted = Web::new(svc, cookie_secure, limiter, flows)?;
    Ok(app.merge(router(Arc::new(hosted))))
}

/// The hosted pages, wrapped in the security headers.
pub(crate) fn router(web: Arc<Web>) -> Router {
    Router::new()
        .route(PREFIX, get(|| async { see_other(LANDING) }))
        .route(LANDING, get(landing))
        .route(LOGIN, get(login_page).post(login_submit))
        .route(authorize::AUTHORIZE, get(authorize::authorize))
        .route(
            token::TOKEN,
            post(token::token).layer(DefaultBodyLimit::max(token::MAX_TOKEN_BODY_BYTES)),
        )
        .route(
            device::DEVICE_AUTHORIZATION,
            post(device::device_authorization).layer(DefaultBodyLimit::max(device::MAX_DEVICE_BODY_BYTES)),
        )
        .route(device::DEVICE, get(device::device_page))
        .route(device::DEVICE_APPROVE, post(device::approve))
        .route(device::DEVICE_DENY, post(device::deny))
        .route(
            revoke::REVOKE,
            post(revoke::revoke).layer(DefaultBodyLimit::max(revoke::MAX_REVOKE_BODY_BYTES)),
        )
        .route("/accounts/oidc/epic", post(epic_start))
        .route("/accounts/oidc/google", post(google_start))
        .route("/accounts/oidc/logout", post(logout))
        .route("/accounts/oidc/assets/tokens.css", get(|| css(TOKENS_CSS)))
        .route("/accounts/oidc/assets/fonts.css", get(|| css(FONTS_CSS)))
        .route(
            "/accounts/oidc/assets/fonts/Inter-Regular.woff2",
            get(|| font(INTER_REGULAR)),
        )
        .route(
            "/accounts/oidc/assets/fonts/Inter-Medium.woff2",
            get(|| font(INTER_MEDIUM)),
        )
        .route("/accounts/oidc/assets/fonts/Inter-Bold.woff2", get(|| font(INTER_BOLD)))
        .route("/accounts/oidc/assets/bundle.css", get(|| css(BUNDLE_CSS)))
        .layer(middleware::from_fn(security_headers))
        .with_state(web)
}

fn with_security_headers(router: Router) -> Router {
    router.layer(middleware::from_fn(security_headers))
}

/// No inline script, no framing, no caching; inline `style=` attributes as in `core/admin`.
async fn security_headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn css(body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], body).into_response()
}

async fn font(body: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, "font/woff2")], body).into_response()
}

fn session_lookup_failed(e: sqlx::Error) -> Response {
    tracing::error!(err = %e, "browser session lookup failed");
    (StatusCode::INTERNAL_SERVER_ERROR, "session lookup failed").into_response()
}

pub(crate) fn see_other(location: &str) -> Response {
    let location = HeaderValue::from_str(location).unwrap_or_else(|_| HeaderValue::from_static(LANDING));
    (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response()
}

/// Where a sign-in may send the browser: a path under `/accounts/oidc/` with its query
/// kept, at most [`MAX_RETURN_TO_BYTES`], printable ASCII, with no `//`, no backslash, no
/// `#` and no dot segment (a browser would resolve one out of the prefix, and drops a
/// fragment before resolving). Anything else is the landing page.
pub(crate) fn safe_return_to(raw: Option<&str>) -> &str {
    let Some(raw) = raw else { return LANDING };
    let path = raw.split_once('?').map_or(raw, |(path, _)| path);
    let ok = raw.len() <= MAX_RETURN_TO_BYTES
        && raw.starts_with(LANDING)
        && raw.bytes().all(|b| b.is_ascii_graphic())
        && !raw.contains("//")
        && !raw.contains('\\')
        && !raw.contains('#')
        && !path.split('/').any(is_dot_segment);
    if ok {
        raw
    } else {
        LANDING
    }
}

fn is_dot_segment(segment: &str) -> bool {
    let decoded = segment.to_ascii_lowercase().replace("%2e", ".");
    decoded == "." || decoded == ".."
}

fn well_formed_token(value: &str) -> bool {
    value.len() == 43
        && base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// `GET /accounts/oidc/` — the signed-in landing page; a signed-out browser goes to the form.
async fn landing(State(web): State<Arc<Web>>, jar: CookieJar) -> Response {
    let session = match web.signed_in(&jar).await {
        Ok(Some(session)) => session,
        Ok(None) => return see_other(LOGIN),
        Err(e) => return session_lookup_failed(e),
    };
    match web.svc.store.user_summary(&session.user_id).await {
        Ok(Some(user)) => web.render(
            "landing.html",
            StatusCode::OK,
            LandingView {
                handle: &user.handle,
                csrf: &session.csrf_token,
            },
        ),
        Ok(None) => see_other(LOGIN),
        Err(e) => {
            tracing::error!(err = %e, "signed-in user lookup failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "user lookup failed").into_response()
        }
    }
}

/// `GET /accounts/oidc/login` — the form; an already signed-in browser goes straight on.
async fn login_page(State(web): State<Arc<Web>>, jar: CookieJar, Query(q): Query<LoginQuery>) -> Response {
    let return_to = safe_return_to(q.return_to.as_deref());
    let error = if q.epic.as_deref() == Some("error") {
        EPIC_ERROR
    } else if q.google.as_deref() == Some("error") {
        GOOGLE_ERROR
    } else {
        ""
    };
    match web.signed_in(&jar).await {
        Ok(Some(_)) => see_other(return_to),
        Ok(None) => web.render_login(&jar, StatusCode::OK, error, return_to),
        Err(e) => session_lookup_failed(e),
    }
}

/// `POST /accounts/oidc/login` — per-IP limiter, login-CSRF double submit, then the
/// service's `verify_password`; success mints a browser session and follows `return_to`.
async fn login_submit(
    State(web): State<Arc<Web>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> Response {
    let return_to = safe_return_to(Some(&form.return_to));
    if let Some(busy) = web.limited(peer, &headers, &jar, return_to) {
        return busy;
    }
    let cookie_csrf = jar.get(LOGIN_CSRF_COOKIE).map(|c| c.value()).unwrap_or("");
    if cookie_csrf.is_empty() || !ct_eq(cookie_csrf.as_bytes(), form.csrf.as_bytes()) {
        return web.render_login(&jar, StatusCode::FORBIDDEN, EXPIRED_FORM_ERROR, return_to);
    }
    let email = normalize_email(&form.email);
    let verified = match web.svc.verify_password(&email, form.password).await {
        Ok(verified) => verified,
        Err(e) if e.status == opsapi::Status::Unauthorized => {
            return web.render_login(&jar, StatusCode::UNAUTHORIZED, GENERIC_LOGIN_ERROR, return_to);
        }
        Err(e) if e.status == opsapi::Status::Unavailable => {
            return web.render_login(&jar, StatusCode::SERVICE_UNAVAILABLE, BUSY_ERROR, return_to);
        }
        Err(e) => {
            tracing::error!(err = %e, "browser sign-in failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "sign-in failed").into_response();
        }
    };
    // A browser already signed in gets a new session; the one it held ends with the mint, not at expiry.
    let replaces = held_session_digest(&jar);
    let minted = match web
        .svc
        .issue_password_browser_session(&verified, replaces.as_deref())
        .await
    {
        Ok(minted) => minted,
        Err(e) if e.status == opsapi::Status::Unauthorized => {
            return web.render_login(&jar, StatusCode::UNAUTHORIZED, GENERIC_LOGIN_ERROR, return_to);
        }
        Err(e) => {
            tracing::error!(err = %e, "browser session mint failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "sign-in failed").into_response();
        }
    };
    let mut resp = see_other(return_to);
    let h = resp.headers_mut();
    h.append(header::SET_COOKIE, web.session_cookie(&minted.token));
    h.append(header::SET_COOKIE, web.cookie(LOGIN_CSRF_COOKIE, "", "Strict", 0));
    resp
}

/// `POST /accounts/oidc/epic` — the Epic start: [`oauth_start`] over the Epic flow.
async fn epic_start(
    State(web): State<Arc<Web>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<StartForm>,
) -> Response {
    let flow = web.flows.epic.as_deref().map(|epic| &**epic);
    oauth_start(&web, flow, peer, &headers, &jar, form).await
}

/// `POST /accounts/oidc/google` — the Google start: [`oauth_start`] over the Google flow.
async fn google_start(
    State(web): State<Arc<Web>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<StartForm>,
) -> Response {
    oauth_start(&web, web.flows.google.as_deref(), peer, &headers, &jar, form).await
}

/// The digest of the session the browser holds, which a sign-in from it replaces; an
/// over-cap cookie names no session.
fn held_session_digest(jar: &CookieJar) -> Option<Vec<u8>> {
    jar.get(SESSION_COOKIE)
        .map(|c| c.value())
        .filter(|token| crate::opaque_token_within_cap(token))
        .map(session::digest)
}

/// The form start every provider shares: per-IP limiter, 404 when `flow` is not
/// configured, login-CSRF double submit, then a `browser` state row and a 303 to the
/// provider's authorize URL with the binding cookie.
async fn oauth_start(
    web: &Web,
    flow: Option<&OAuthFlow>,
    peer: SocketAddr,
    headers: &HeaderMap,
    jar: &CookieJar,
    form: StartForm,
) -> Response {
    let return_to = safe_return_to(Some(&form.return_to));
    if let Some(busy) = web.limited(peer, headers, jar, return_to) {
        return busy;
    }
    let Some(flow) = flow else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let cookie_csrf = jar.get(LOGIN_CSRF_COOKIE).map(|c| c.value()).unwrap_or("");
    if cookie_csrf.is_empty() || !ct_eq(cookie_csrf.as_bytes(), form.csrf.as_bytes()) {
        return web.render_login(jar, StatusCode::FORBIDDEN, EXPIRED_FORM_ERROR, return_to);
    }
    // The callback path never receives this cookie, so the state carries the session it replaces.
    let replaces = held_session_digest(jar);
    let binding = oauth_flow::browser_binding(jar);
    let intent = Intent::Browser {
        return_to: return_to.to_string(),
        replaces,
    };
    let provider = flow.provider();
    let state = match flow.new_state(intent, binding.clone()).await {
        Ok(state) => state,
        Err(e) => {
            tracing::error!(err = %e, "{provider} browser start: state persistence failed");
            return web.render_login(jar, StatusCode::SERVICE_UNAVAILABLE, BUSY_ERROR, return_to);
        }
    };
    let location = match flow.authorize_url_for(&state).map(|url| HeaderValue::from_str(&url)) {
        Ok(Ok(location)) => location,
        Ok(Err(e)) => {
            tracing::error!(err = %e, "{provider} browser start: authorize url is not a header value");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response();
        }
        Err(e) => {
            tracing::error!(err = %e, "{provider} browser start: authorize url build failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response();
        }
    };
    let mut resp = (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response();
    resp.headers_mut().append(
        header::SET_COOKIE,
        oauth_flow::binding_set_cookie(&binding, web.cookie_secure),
    );
    resp
}

/// `POST /accounts/oidc/logout` — session and its CSRF token required; deletes the
/// session and clears the cookie.
async fn logout(State(web): State<Arc<Web>>, jar: CookieJar, Form(form): Form<LogoutForm>) -> Response {
    let session = match web.signed_in(&jar).await {
        Ok(Some(session)) => session,
        Ok(None) => return (StatusCode::FORBIDDEN, "not signed in").into_response(),
        Err(e) => return session_lookup_failed(e),
    };
    if !ct_eq(form.csrf.as_bytes(), session.csrf_token.as_bytes()) {
        return (StatusCode::FORBIDDEN, "invalid csrf token").into_response();
    }
    let token = jar.get(SESSION_COOKIE).map(|c| c.value()).unwrap_or("");
    if let Err(e) = web.svc.store.delete_browser_session(token).await {
        tracing::error!(err = %e, "browser session delete failed");
        return (StatusCode::INTERNAL_SERVER_ERROR, "logout failed").into_response();
    }
    let mut resp = see_other(LOGIN);
    resp.headers_mut()
        .append(header::SET_COOKIE, web.cookie(SESSION_COOKIE, "", "Lax", 0));
    resp
}
