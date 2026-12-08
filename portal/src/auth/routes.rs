//! The sign-in routes and the layer that sends a request without a live session to `/login`.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Query, Request, State};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{AppendHeaders, Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use serde::Deserialize;

use super::{deadline, AuthError};
use crate::config::CALLBACK_PATH;
use crate::session::{random_token, PreLogin, Session, LOGIN_COOKIE, LOGIN_TTL, SESSION_COOKIE};
use crate::Portal;

/// `GET /login` (the sign-in page), `POST /login` (start a sign-in) and `GET /callback`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/login", get(sign_in_page).post(start)).route(CALLBACK_PATH, get(callback))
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
    HeaderValue::from_str(&format!("{name}={value}; HttpOnly; SameSite=Lax; Path=/{max_age}{secure}"))
        .expect("cookie names and base64url values are header-safe")
}

fn page(portal: &Portal, status: StatusCode, error: Option<&str>, return_to: &str) -> Response {
    match portal.views.sign_in(&portal.config, error, return_to) {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            tracing::error!("render the sign-in page: {error:#}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// The sign-in page with `message` in its error banner; the sign-in cookie is cleared.
fn failed(portal: &Portal, error: &AuthError, return_to: &str) -> Response {
    let (status, message) = match error {
        AuthError::Timeout => (StatusCode::SERVICE_UNAVAILABLE, "Swarog did not answer in time.".to_string()),
        AuthError::Unreachable(_) => (StatusCode::SERVICE_UNAVAILABLE, "Swarog is unreachable.".to_string()),
        AuthError::Refused(code) => (StatusCode::BAD_REQUEST, format!("Swarog returned {code}.")),
        AuthError::Invalid(_) => (StatusCode::BAD_GATEWAY, "Swarog's answer could not be verified.".to_string()),
    };
    tracing::warn!("sign-in failed: {error}");
    let clear = AppendHeaders([(SET_COOKIE, cookie(portal, LOGIN_COOKIE, "", Some(0)))]);
    (clear, page(portal, status, Some(&message), return_to)).into_response()
}

async fn sign_in_page(State(portal): State<Arc<Portal>>, Query(query): Query<ReturnTo>) -> Response {
    page(&portal, StatusCode::OK, None, &safe_return_to(query.next.as_deref()))
}

/// Opens a sign-in in flight under a fresh pre-login cookie and sends the browser to the issuer.
async fn start(State(portal): State<Arc<Portal>>, Form(form): Form<ReturnTo>) -> Response {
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
        return failed(&portal, &AuthError::Invalid("callback without a code".into()), &login.return_to);
    };
    let (tokens, handle) = match portal.issuer.redeem(&portal.config, &code, &login).await {
        Ok(redeemed) => redeemed,
        Err(error) => return failed(&portal, &error, &login.return_to),
    };
    let Some(expires) = deadline(now, tokens.expires_in) else {
        let error = AuthError::Invalid(format!("expires_in {} is out of range", tokens.expires_in));
        return failed(&portal, &error, &login.return_to);
    };
    let id = random_token();
    let session = Session { access_token: tokens.access_token, refresh_token: tokens.refresh_token, handle };
    portal.sessions.insert(id.clone(), session, expires, now);
    let cookies = AppendHeaders([
        (SET_COOKIE, cookie(&portal, LOGIN_COOKIE, "", Some(0))),
        (SET_COOKIE, cookie(&portal, SESSION_COOKIE, &id, None)),
    ]);
    (cookies, Redirect::to(&login.return_to)).into_response()
}

/// Passes a request with a live session on, the [`Session`] in its extensions; any other goes
/// to `/login`, which returns to the requested page.
pub(crate) async fn require_session(
    State(portal): State<Arc<Portal>>,
    jar: CookieJar,
    mut request: Request,
    next: Next,
) -> Response {
    let session = jar.get(SESSION_COOKIE).and_then(|c| portal.sessions.get(c.value(), Instant::now()));
    match session {
        Some(session) => {
            request.extensions_mut().insert(session);
            next.run(request).await
        }
        None => {
            let target = request.uri().path_and_query().map_or("/", |p| p.as_str());
            Redirect::to(&format!("/login?next={}", encode(target))).into_response()
        }
    }
}
