//! The sign-in and sign-out routes, and the layers that keep a session's login fresh: one sends a
//! request without a live session to `/login`, the other serves it as an anonymous visitor.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::to_bytes;
use axum::extract::{Query, Request, State};
use axum::http::header::{RETRY_AFTER, SET_COOKIE};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{AppendHeaders, Html, IntoResponse, IntoResponseParts, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::refresh::{keep_fresh, Fresh};
use super::{deadline, AuthError};
use crate::browse_pages::COUNT_BUDGET;
use crate::config::CALLBACK_PATH;
use crate::limiter::Limiter;
use crate::lore::RepositoryId;
use crate::pages::Failure;
use crate::pin_pages::is_back;
use crate::request_id;
use crate::session::{random_token, Login, PreLogin, ProfileCache, Session, LOGIN_COOKIE, LOGIN_TTL, SESSION_COOKIE};
use crate::visitor::Visitor;
use crate::Portal;

/// `GET /login` (the sign-in page), `POST /login` (start a sign-in), `GET /callback` and
/// `POST /logout`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/login", get(sign_in_page).post(start))
        .route(CALLBACK_PATH, get(callback))
        .route("/logout", post(logout))
}

/// The page a sign-in returns to: a local path, never another origin.
#[derive(Deserialize)]
struct ReturnTo {
    next: Option<String>,
}

/// `next` when it is a path on this origin, else `/`.
pub(crate) fn safe_return_to(next: Option<&str>) -> String {
    match next {
        Some(path)
            if path.starts_with('/')
                && !path.starts_with("//")
                && !path.contains('\\')
                && !path.chars().any(char::is_control) =>
        {
            path.to_string()
        }
        _ => "/".to_string(),
    }
}

fn encode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

/// `name=value`, HttpOnly, SameSite=Lax, Path=/, Secure unless the dev opt-out; `max_age`
/// `Some(0)` clears it, `None` lives as long as the browser session.
fn cookie(portal: &Portal, name: &str, value: &str, max_age: Option<u64>) -> HeaderValue {
    let max_age = max_age.map(|secs| format!("; Max-Age={secs}")).unwrap_or_default();
    let secure = if portal.config.cookie_secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{name}={value}; HttpOnly; SameSite=Lax; Path=/{max_age}{secure}"
    ))
    .expect("cookie names and base64url values are header-safe")
}

/// The sign-in page answered with `status`; a 5xx one names the status code and the request id.
fn page(portal: &Portal, status: StatusCode, error: Option<&str>, return_to: &str) -> Response {
    let failure = status.is_server_error().then(|| Failure {
        status: status.as_u16(),
        request_id: request_id::current().map(|tag| format!("req:{}", tag.id)),
    });
    match portal.views.sign_in(&portal.config, error, failure.as_ref(), return_to) {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            tracing::error!("render the sign-in page: {error:#}");
            crate::browse_pages::render_failed(&portal.views, crate::browse_pages::STATE_TEMPLATE)
        }
    }
}

/// The sign-in page with `message` in its error banner; the sign-in cookie is cleared.
fn failed(portal: &Portal, error: &AuthError, return_to: &str) -> Response {
    let (status, message) = match error {
        AuthError::Timeout => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Swarog did not answer in time.".to_string(),
        ),
        AuthError::Unreachable(_) => (StatusCode::SERVICE_UNAVAILABLE, "Swarog is unreachable.".to_string()),
        AuthError::Refused(code) => (StatusCode::BAD_REQUEST, format!("Swarog returned {code}.")),
        AuthError::Invalid(_) => (
            StatusCode::BAD_GATEWAY,
            "Swarog's answer could not be verified.".to_string(),
        ),
    };
    tracing::warn!("sign-in failed: {error}");
    let clear = AppendHeaders([(SET_COOKIE, cookie(portal, LOGIN_COOKIE, "", Some(0)))]);
    (clear, page(portal, status, Some(&message), return_to)).into_response()
}

async fn sign_in_page(State(portal): State<Arc<Portal>>, Query(query): Query<ReturnTo>) -> Response {
    page(&portal, StatusCode::OK, None, &safe_return_to(query.next.as_deref()))
}

/// Opens a sign-in in flight under a fresh pre-login cookie and sends the browser to the issuer.
/// A client over its sign-in limit (owner decision Q2) gets 429 and nothing is stored.
async fn start(
    State(portal): State<Arc<Portal>>,
    Extension(Visitor(client)): Extension<Visitor>,
    Form(form): Form<ReturnTo>,
) -> Response {
    if !portal.login_limiter.allow(client, Instant::now()) {
        tracing::warn!("sign-in refused: {client} is over its sign-in limit");
        let message = "Too many sign-in attempts from your address. Wait a moment.";
        let return_to = safe_return_to(form.next.as_deref());
        let retry = AppendHeaders([(RETRY_AFTER, HeaderValue::from_static("1"))]);
        return (
            retry,
            page(&portal, StatusCode::TOO_MANY_REQUESTS, Some(message), &return_to),
        )
            .into_response();
    }
    let login = PreLogin {
        state: random_token(),
        nonce: random_token(),
        verifier: random_token(),
        return_to: safe_return_to(form.next.as_deref()),
    };
    let url = match portal.issuer.authorize_url(&portal.config, &login).await {
        Ok(url) => url,
        Err(error) => return failed(&portal, &error, &login.return_to),
    };
    let key = random_token();
    let now = Instant::now();
    portal.logins.insert(key.clone(), login, now + LOGIN_TTL, now);
    let set = cookie(&portal, LOGIN_COOKIE, &key, Some(LOGIN_TTL.as_secs()));
    (AppendHeaders([(SET_COOKIE, set)]), Redirect::to(url.as_str())).into_response()
}

#[derive(Deserialize)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Ends the sign-in named by the pre-login cookie, once: the entry is taken before any check,
/// so a replayed or forged callback finds nothing.
async fn callback(State(portal): State<Arc<Portal>>, jar: CookieJar, Query(query): Query<Callback>) -> Response {
    let now = Instant::now();
    let login = jar.get(LOGIN_COOKIE).and_then(|c| portal.logins.take(c.value(), now));
    let Some(login) = login.filter(|login| query.state.as_deref() == Some(login.state.as_str())) else {
        let error = AuthError::Invalid("no sign-in in flight matches this callback".into());
        tracing::warn!("sign-in failed: {error}");
        let clear = AppendHeaders([(SET_COOKIE, cookie(&portal, LOGIN_COOKIE, "", Some(0)))]);
        let message = "This sign-in expired or was already used.";
        return (clear, page(&portal, StatusCode::BAD_REQUEST, Some(message), "/")).into_response();
    };
    if let Some(code) = query.error {
        return failed(&portal, &AuthError::Refused(code), &login.return_to);
    }
    let Some(code) = query.code else {
        return failed(
            &portal,
            &AuthError::Invalid("callback without a code".into()),
            &login.return_to,
        );
    };
    let (tokens, who) = match portal.issuer.redeem(&portal.config, &code, &login).await {
        Ok(redeemed) => redeemed,
        Err(error) => return failed(&portal, &error, &login.return_to),
    };
    let Some(expires) = deadline(now, tokens.expires_in) else {
        let error = AuthError::Invalid(format!("expires_in {} is out of range", tokens.expires_in));
        return failed(&portal, &error, &login.return_to);
    };
    let id = random_token();
    let signed_in = Login {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires,
    };
    let session_deadline = signed_in.session_deadline(now);
    let handle = who.handle.clone();
    let profile = hydrate_profile(&portal, &signed_in.access_token).await;
    let session = Session::with_sid(who.user_id, who.handle, who.sid, signed_in);
    session.set_profile_cache(profile);
    portal.sessions.insert(id.clone(), session, session_deadline, now);
    let cookies = AppendHeaders([
        (SET_COOKIE, cookie(&portal, LOGIN_COOKIE, "", Some(0))),
        (SET_COOKIE, cookie(&portal, SESSION_COOKIE, &id, None)),
    ]);
    let target = landing(&login.return_to);
    match portal.views.finishing_sign_in(&handle, &login.return_to, target) {
        Ok(html) => (cookies, Html(html)).into_response(),
        Err(error) => {
            tracing::error!("render the finishing sign-in page: {error:#}");
            (cookies, Redirect::to(&login.return_to)).into_response()
        }
    }
}

async fn hydrate_profile(portal: &Portal, access_token: &str) -> Option<ProfileCache> {
    match tokio::time::timeout(COUNT_BUDGET, portal.gateway.profile(access_token).me()).await {
        Ok(Ok(me)) => Some(ProfileCache {
            profile_name: me.profile_name,
            show_profile_name: me.show_profile_name,
        }),
        Ok(Err(error)) => {
            tracing::warn!("sign-in profile hydration failed: {error}");
            None
        }
        Err(_) => {
            tracing::warn!("sign-in profile hydration timed out after {COUNT_BUDGET:?}");
            None
        }
    }
}

/// The readable name of the page a sign-in lands on: its path, query dropped. A repository page
/// (`/r/{id}/...`) has none, since its name would cost a call and its id is never shown.
pub(crate) fn landing(return_to: &str) -> Option<&str> {
    let path = return_to.split(['?', '#']).next().unwrap_or_default();
    (path != "/r" && !path.starts_with("/r/")).then_some(path)
}

/// The most of a form's body [`return_page`] reads, and for how long: the client has no session.
const FORM_LIMIT: usize = 64 * 1024;
const FORM_BUDGET: Duration = Duration::from_secs(5);

/// The page a sign-in returns to from `request`: the requested page of a GET. A form's address may answer POST alone,
/// so a form returns to its `back` field when [`is_back`] allows it, else to the repository its path names, else home.
async fn return_page(request: Request) -> String {
    if matches!(*request.method(), Method::GET | Method::HEAD) {
        return request.uri().path_and_query().map_or("/", |p| p.as_str()).to_string();
    }
    let id = request
        .uri()
        .path()
        .strip_prefix("/r/")
        .and_then(|rest| rest.split('/').next());
    let base = id
        .and_then(RepositoryId::parse)
        .map_or_else(|| "/".to_string(), |id| format!("/r/{}", id.hex()));
    let read = tokio::time::timeout(FORM_BUDGET, to_bytes(request.into_body(), FORM_LIMIT)).await;
    let Ok(Ok(form)) = read else {
        return base;
    };
    let back = url::form_urlencoded::parse(&form).find(|(name, _)| name == "back");
    match back {
        Some((_, back)) if is_back(&back, &base) => back.into_owned(),
        _ => base,
    }
}

async fn to_login(request: Request) -> Response {
    let target = return_page(request).await;
    Redirect::to(&format!("/login?next={}", encode(&target))).into_response()
}

/// Passes a request with a live session on, its login refreshed when due ([`keep_fresh`]) and both
/// `Some(Arc<Session>)` and `Arc<Session>` in its extensions; any other goes to `/login`, which returns to
/// [`return_page`]. An issuer outage with an expired login answers the retry page.
pub(crate) async fn require_session(
    State(portal): State<Arc<Portal>>,
    jar: CookieJar,
    request: Request,
    next: Next,
) -> Response {
    match admit(&portal, None, jar, request).await {
        Admitted::Goes(request) | Admitted::Ended(request) => next.run(request).await,
        Admitted::Answered(response) => response,
    }
}

/// Who sent the form of a request that passed [`require_session_or_form`].
#[derive(Clone)]
pub(crate) struct FormSender {
    /// The browser says that a page of the portal sent it.
    pub(crate) own_page: bool,
    /// The session whose login could not be renewed now.
    pub(crate) waiting: Option<Arc<Session>>,
}

/// [`require_session`] of pages with much typed text in their forms: a form a page of the portal sent goes on without
/// a live session, with `None::<Arc<Session>>` and [`FormSender`] in its extensions, so that the text is shown again.
/// It counts against the anonymous limit.
pub(crate) async fn require_session_or_form(
    State(portal): State<Arc<Portal>>,
    Extension(Visitor(client)): Extension<Visitor>,
    jar: CookieJar,
    mut request: Request,
    next: Next,
) -> Response {
    let mut form = None;
    if request.method() == Method::POST {
        let site = request.headers().get("sec-fetch-site");
        let own_page = site.is_some_and(|site| site.as_bytes() == b"same-origin");
        form = own_page.then_some(client);
        request.extensions_mut().insert(FormSender {
            own_page,
            waiting: None,
        });
    }
    match admit(&portal, form, jar, request).await {
        Admitted::Goes(request) => next.run(request).await,
        Admitted::Ended(request) => (signed_out(&portal), next.run(request).await).into_response(),
        Admitted::Answered(response) => response,
    }
}

/// What becomes of a request to a page behind a session. The page runs outside of [`admit`], whose frame would
/// otherwise lie under every page's.
enum Admitted {
    Goes(Request),
    /// Goes on as a form without a session, whose cookie is to be cleared.
    Ended(Request),
    Answered(Response),
}

/// Puts the live session of `request` into its extensions. Without one, a form from the client `form` goes on as
/// [`require_session_or_form`] says, and any other request is answered.
async fn admit(portal: &Portal, form: Option<IpAddr>, jar: CookieJar, mut request: Request) -> Admitted {
    let id = jar.get(SESSION_COOKIE).map(|c| c.value().to_string());
    let live = id.and_then(|id| portal.sessions.get(&id, Instant::now()).map(|session| (id, session)));
    let Some((id, session)) = live else {
        return match form {
            Some(client) => typed(portal, client, None, request).map_or_else(Admitted::Answered, Admitted::Goes),
            None => Admitted::Answered(to_login(request).await),
        };
    };
    match (keep_fresh(portal, &id, &session, Instant::now).await, form) {
        (Fresh::Ready, _) => {
            request.extensions_mut().insert(Some(session.clone()));
            request.extensions_mut().insert(session);
            Admitted::Goes(request)
        }
        (Fresh::Ended, Some(client)) => match typed(portal, client, None, request) {
            Ok(request) => Admitted::Ended(request),
            Err(refused) => Admitted::Answered((signed_out(portal), refused).into_response()),
        },
        (Fresh::Ended, None) => Admitted::Answered((signed_out(portal), to_login(request).await).into_response()),
        (Fresh::Unavailable(error), Some(client)) => {
            tracing::warn!("a form came with a login that was not renewed: {error}");
            typed(portal, client, Some(session), request).map_or_else(Admitted::Answered, Admitted::Goes)
        }
        (Fresh::Unavailable(error), None) => Admitted::Answered(failed(portal, &error, &return_page(request).await)),
    }
}

/// Clears the cookie of a session that ended.
fn signed_out(portal: &Portal) -> impl IntoResponseParts {
    AppendHeaders([(SET_COOKIE, cookie(portal, SESSION_COOKIE, "", Some(0)))])
}

/// `request` as a form without a session.
#[allow(clippy::result_large_err)]
fn typed(
    portal: &Portal,
    client: IpAddr,
    waiting: Option<Arc<Session>>,
    mut request: Request,
) -> Result<Request, Response> {
    if !portal.anonymous_limiter.allow(client, Instant::now()) {
        tracing::warn!("a form without a session refused: {client} is over its limit");
        return Err(over_limit());
    }
    request.extensions_mut().insert(FormSender {
        own_page: true,
        waiting,
    });
    request.extensions_mut().insert(None::<Arc<Session>>);
    Ok(request)
}

fn over_limit() -> Response {
    let retry = AppendHeaders([(RETRY_AFTER, HeaderValue::from_static("1"))]);
    let message = "Too many requests from your address. Wait a moment.";
    (StatusCode::TOO_MANY_REQUESTS, retry, message).into_response()
}

/// Passes a request with a live session on as [`require_session`] does; any other goes on with
/// `None::<Arc<Session>>` in its extensions, an ended session's cookie cleared, unless its client
/// is over the anonymous limit: then 429, nothing read.
pub(crate) async fn optional_session(
    State(portal): State<Arc<Portal>>,
    visitor: Extension<Visitor>,
    jar: CookieJar,
    request: Request,
    next: Next,
) -> Response {
    optional(&portal, &portal.anonymous_limiter, visitor, jar, request, next).await
}

/// [`optional_session`] of the media route, whose visitors have a limit of their own: a page asks for its pictures at
/// once.
pub(crate) async fn optional_media_session(
    State(portal): State<Arc<Portal>>,
    visitor: Extension<Visitor>,
    jar: CookieJar,
    request: Request,
    next: Next,
) -> Response {
    optional(&portal, &portal.media_limiter, visitor, jar, request, next).await
}

async fn optional(
    portal: &Arc<Portal>,
    limiter: &Limiter,
    Extension(Visitor(client)): Extension<Visitor>,
    jar: CookieJar,
    mut request: Request,
    next: Next,
) -> Response {
    let now = Instant::now();
    let mut ended = false;
    let id = jar.get(SESSION_COOKIE).map(|c| c.value().to_string());
    if let Some((id, session)) = id.and_then(|id| portal.sessions.get(&id, now).map(|session| (id, session))) {
        match keep_fresh(portal, &id, &session, Instant::now).await {
            Fresh::Ready => {
                request.extensions_mut().insert(Some(session));
                return next.run(request).await;
            }
            Fresh::Ended => ended = true,
            Fresh::Unavailable(error) => {
                let target = request.uri().path_and_query().map_or("/", |p| p.as_str()).to_string();
                return failed(portal, &error, &target);
            }
        }
    }
    let mut response = if limiter.allow(client, now) {
        request.extensions_mut().insert(None::<Arc<Session>>);
        next.run(request).await
    } else {
        tracing::warn!("an anonymous page refused: {client} is over its limit");
        over_limit()
    };
    if ended {
        response
            .headers_mut()
            .append(SET_COOKIE, cookie(portal, SESSION_COOKIE, "", Some(0)));
    }
    response
}

#[derive(Deserialize)]
struct Logout {
    csrf: Option<String>,
}

/// Whether `a` and `b` are equal, in a time that depends only on their lengths.
pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Ends the session named by the cookie when the form carries its CSRF token: the session is
/// dropped, its refresh token revoked at the issuer (a failed revocation is logged; the session
/// is gone either way) and the cookie cleared. A post without the session's token is refused
/// and changes nothing; one without a live session only clears the cookie.
async fn logout(State(portal): State<Arc<Portal>>, jar: CookieJar, Form(form): Form<Logout>) -> Response {
    let now = Instant::now();
    let clear = AppendHeaders([(SET_COOKIE, cookie(&portal, SESSION_COOKIE, "", Some(0)))]);
    let id = jar.get(SESSION_COOKIE).map(|c| c.value().to_string());
    let Some((id, session)) = id.and_then(|id| portal.sessions.get(&id, now).map(|session| (id, session))) else {
        return (clear, Redirect::to("/login")).into_response();
    };
    if !form.csrf.as_deref().is_some_and(|csrf| same(csrf, &session.csrf)) {
        tracing::warn!("sign-out refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    portal.sessions.take(&id, now);
    let refresh_token = session.login.lock().await.refresh_token.take();
    if let Some(refresh_token) = refresh_token {
        if let Err(error) = portal.issuer.revoke(&portal.config, &refresh_token).await {
            tracing::warn!("sign-out: the refresh token was not revoked: {error}");
        }
    }
    (clear, Redirect::to("/login")).into_response()
}
