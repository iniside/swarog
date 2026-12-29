//! The shop page's session routes under `/accounts/session`: register, also as a guest, sign in, guest, refresh, sign
//! out, change the password, set a forgotten one and verify the contact email by mail. A session is answered as its access token only; the
//! refresh token is an HttpOnly cookie scoped to these routes, so no script ever holds it. They exist only when `ACCOUNTS_SHOP_*` is set
//! ([`ShopConfig`]). [`guard`] wraps every route of [`router`].

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use accountsapi::grant_types::{GUEST, PASSWORD, REFRESH_TOKEN};
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use axum_extra::extract::CookieJar;
use emailaddress::is_email;
use opsapi::{Error, Status};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::revoke::end_login;
use super::token::has_content_type;
use super::{cookie_at, security_headers, well_formed_token, LoginLimiter};
use crate::epic_oauth::bearer;
use crate::service_customer::is_hidden;
use crate::service_reset::dead_link;
use crate::service_verify::CountedRequest;
use crate::store::one_time::Quota;
use crate::{guest, normalize_email, oidc, store, LoginClient, RefreshPresenter, Service, INVALID_CLIENT};

pub(crate) const PREFIX: &str = "/accounts/session";
pub(crate) const REFRESH_COOKIE: &str = "swarog_shop_refresh";
/// The header, always `1`, that a cross-site form cannot send and a cross-site script may send only
/// after a CORS preflight, which nothing here answers.
pub(crate) const MARKER_HEADER: &str = "x-swarog-session";
const MAX_BODY_BYTES: usize = 8 * 1024;
/// A link in a mail stays well inside a mail's own limits.
const MAX_BASE_URL_BYTES: usize = 1024;
/// How many mails of one kind are worked on at once, and how long one may take.
const MAIL_SLOTS: usize = 8;
const MAIL_BUDGET: Duration = Duration::from_secs(10);

const CLIENT_ID_ENV: &str = "ACCOUNTS_SHOP_CLIENT_ID";
const ORIGINS_ENV: &str = "ACCOUNTS_SHOP_ORIGINS";
const BASE_URL_ENV: &str = "ACCOUNTS_SHOP_BASE_URL";
const VERIFICATION_MAILS_ENV: &str = "ACCOUNTS_SHOP_VERIFICATION_MAILS_PER_HOUR";
/// Above the registrations a small shop sees in an hour, and at most 2400 mails a day to strangers when abused.
pub(crate) const DEFAULT_VERIFICATION_MAILS: i32 = 100;

/// What turns the routes on: the client every session is minted for, the origins whose pages may
/// call them and the shop's address for links. No request header stands in for any of them.
pub(crate) struct ShopConfig {
    pub(crate) client_id: String,
    pub(crate) origins: Vec<String>,
    pub(crate) base_url: url::Url,
    /// The verification mails of the whole deployment.
    pub(crate) verification_quota: Quota,
}

impl ShopConfig {
    pub(crate) fn from_env() -> anyhow::Result<Option<ShopConfig>> {
        let read = |key: &str| match std::env::var(key) {
            Ok(value) => Ok(value),
            Err(std::env::VarError::NotPresent) => Ok(String::new()),
            Err(std::env::VarError::NotUnicode(_)) => anyhow::bail!("invalid {key}: not UTF-8"),
        };
        ShopConfig::parse(
            &read(CLIENT_ID_ENV)?,
            &read(ORIGINS_ENV)?,
            &read(BASE_URL_ENV)?,
            &read(VERIFICATION_MAILS_ENV)?,
        )
    }

    /// `None` when the first three are blank; an error when only some are, or when any setting is malformed. A blank
    /// `mails_per_hour` is [`DEFAULT_VERIFICATION_MAILS`].
    pub(crate) fn parse(
        client_id: &str,
        origins: &str,
        base_url: &str,
        mails_per_hour: &str,
    ) -> anyhow::Result<Option<ShopConfig>> {
        let mails_per_hour = match mails_per_hour.trim() {
            "" => DEFAULT_VERIFICATION_MAILS,
            raw => raw.parse().ok().filter(|n| *n > 0).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid {VERIFICATION_MAILS_ENV} {raw:?}: must be a whole number from 1 to {}",
                    i32::MAX
                )
            })?,
        };
        let settings = [
            (CLIENT_ID_ENV, client_id),
            (ORIGINS_ENV, origins),
            (BASE_URL_ENV, base_url),
        ];
        let blank: Vec<&str> = settings
            .iter()
            .filter(|(_, value)| value.trim().is_empty())
            .map(|(key, _)| *key)
            .collect();
        if blank.len() == settings.len() {
            return Ok(None);
        }
        if !blank.is_empty() {
            anyhow::bail!(
                "the shop session routes need {CLIENT_ID_ENV}, {ORIGINS_ENV} and {BASE_URL_ENV} together; \
                 not set: {}",
                blank.join(", ")
            );
        }
        if !crate::client_id_within_cap(client_id) || !client_id.bytes().all(|b| b.is_ascii_graphic()) {
            anyhow::bail!("invalid {CLIENT_ID_ENV} {client_id:?}: not a client id");
        }
        let origins: Vec<String> = origins.split(',').map(|o| o.trim().to_string()).collect();
        if let Some(bad) = origins.iter().find(|o| !is_origin(o)) {
            anyhow::bail!(
                "invalid {ORIGINS_ENV} entry {bad:?}: must be an http or https origin as a browser sends it, \
                 such as https://shop.example, with no path, trailing slash or default port"
            );
        }
        let Some(base_url) = parse_base_url(base_url) else {
            anyhow::bail!(
                "invalid {BASE_URL_ENV} {base_url:?}: must be a canonical http or https URL ending in /, \
                 with no user, query or fragment and at most {MAX_BASE_URL_BYTES} bytes"
            );
        };
        if !origins.contains(&base_url.origin().ascii_serialization()) {
            anyhow::bail!("invalid {BASE_URL_ENV} {base_url}: its origin is not listed in {ORIGINS_ENV}");
        }
        Ok(Some(ShopConfig {
            client_id: client_id.to_string(),
            origins,
            base_url,
            verification_quota: Quota::of_deployment(mails_per_hour),
        }))
    }
}

fn is_origin(raw: &str) -> bool {
    url::Url::parse(raw)
        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.origin().ascii_serialization() == raw)
}

fn parse_base_url(raw: &str) -> Option<url::Url> {
    url::Url::parse(raw).ok().filter(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && u.path().ends_with('/')
            && u.as_str() == raw
            && raw.len() <= MAX_BASE_URL_BYTES
    })
}

struct Shop {
    svc: Arc<Service>,
    cookie_secure: bool,
    limiter: Arc<LoginLimiter>,
    config: ShopConfig,
    reset_slots: Arc<Semaphore>,
    verification_slots: Arc<Semaphore>,
}

/// Every session route, behind [`guard`]. A layer wraps only the routes added before it, so a new route goes
/// above the `.layer` calls: below them it would answer unguarded.
pub(crate) fn router(svc: Arc<Service>, cookie_secure: bool, limiter: Arc<LoginLimiter>, config: ShopConfig) -> Router {
    let shop = Arc::new(Shop {
        svc,
        cookie_secure,
        limiter,
        config,
        reset_slots: Arc::new(Semaphore::new(MAIL_SLOTS)),
        verification_slots: Arc::new(Semaphore::new(MAIL_SLOTS)),
    });
    Router::new()
        .route("/accounts/session/register", post(register))
        .route("/accounts/session/login", post(login))
        .route("/accounts/session/guest", post(create_guest))
        .route("/accounts/session/guest/register", post(register_guest))
        .route("/accounts/session/refresh", post(refresh))
        .route("/accounts/session/logout", post(logout))
        .route("/accounts/session/password", post(change_password))
        .route("/accounts/session/password/reset-request", post(request_reset))
        .route("/accounts/session/password/reset", post(reset_password))
        .route(
            "/accounts/session/email/verification-request",
            post(request_verification),
        )
        .route("/accounts/session/email/verification", post(verify_email))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(shop.clone(), guard))
        .layer(middleware::from_fn(security_headers))
        .with_state(shop)
}

/// Lets through only a request of a page on a configured origin: exactly one `Origin`, from the
/// list, the marker header and a JSON body.
async fn guard(State(shop): State<Arc<Shop>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let origin_ok = match (origins.next(), origins.next()) {
        (Some(origin), None) => shop.config.origins.iter().any(|o| o.as_bytes() == origin.as_bytes()),
        _ => false,
    };
    if !origin_ok || headers.get(MARKER_HEADER).is_none_or(|v| v != "1") {
        return refusal(StatusCode::FORBIDDEN, Status::Forbidden, "request not allowed");
    }
    if !has_content_type(headers, "application/json") {
        return refusal(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Status::Invalid,
            "a JSON body is required",
        );
    }
    next.run(req).await
}

/// The operations' error envelope.
fn refusal(code: StatusCode, status: Status, err: &str) -> Response {
    (code, Json(serde_json::json!({ "status": status, "err": err }))).into_response()
}

fn limited() -> Response {
    let mut resp = refusal(StatusCode::TOO_MANY_REQUESTS, Status::Unavailable, "too many requests");
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    resp
}

/// The caller's own limit of verification mails is used up. There is no `Retry-After`: a second does not help.
fn own_mails_used_up() -> Response {
    refusal(
        StatusCode::TOO_MANY_REQUESTS,
        Status::Unavailable,
        "too many verification mails for this account today",
    )
}

fn log_client_fault(what: &str) {
    tracing::error!(
        "shop {what}: {CLIENT_ID_ENV} is not a public client with the password, guest and refresh_token grants"
    );
}

fn not_signed_in() -> Response {
    refusal(StatusCode::UNAUTHORIZED, Status::Unauthorized, "not signed in")
}

/// An operation's error as its answer. An internal one is logged and answered without its text, and a
/// client that cannot mint is this deployment's fault, never the caller's credentials.
fn refused(what: &str, e: Error) -> Response {
    match e.status {
        Status::Unauthorized if e.msg == INVALID_CLIENT => {
            log_client_fault(what);
            refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                Status::Unavailable,
                "sign-in is unavailable",
            )
        }
        Status::Internal => {
            tracing::error!(err = %e, "shop {what} failed");
            refusal(StatusCode::INTERNAL_SERVER_ERROR, Status::Internal, "internal error")
        }
        status => {
            let code = StatusCode::from_u16(status.http()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            refusal(code, status, &e.msg)
        }
    }
}

/// The body as `T`. The refusal never quotes the body, which may hold a password.
fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(body).map_err(|_| Error::invalid("malformed body"))
}

/// The refresh token the browser holds; a cookie no mint made is none.
fn held_token(jar: &CookieJar) -> Option<String> {
    jar.get(REFRESH_COOKIE)
        .map(|c| c.value())
        .filter(|v| well_formed_token(v))
        .map(str::to_string)
}

/// Runs `work`, which writes a mail, after the answer that started it: nothing it finds can delay or change that
/// answer. A task lost to a restart sends nothing, and the customer asks again.
fn mail_later(
    slot: OwnedSemaphorePermit,
    what: &'static str,
    work: impl Future<Output = Result<(), Error>> + Send + 'static,
) {
    tokio::spawn(async move {
        let _slot = slot;
        match tokio::time::timeout(MAIL_BUDGET, work).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) if e.status == Status::Internal => {
                tracing::error!(err = %e, "shop {what} failed: no mail was sent");
            }
            Ok(Err(e)) => tracing::info!(reason = %e, "shop {what}: no mail was sent"),
            Err(_) => tracing::error!("shop {what} took over {MAIL_BUDGET:?}: no mail was sent"),
        }
    });
}

/// The answer to a sign-in or a refresh: the session without its refresh token.
#[derive(Serialize)]
struct SignedIn {
    user_id: String,
    token: String,
    access_expires_in_secs: i64,
}

impl Shop {
    fn refresh_cookie(&self, token: &str, max_age: u64) -> HeaderValue {
        cookie_at(PREFIX, self.cookie_secure, REFRESH_COOKIE, token, "Strict", max_age)
    }

    fn clear_cookie(&self, mut resp: Response) -> Response {
        resp.headers_mut()
            .append(header::SET_COOKIE, self.refresh_cookie("", 0));
        resp
    }

    fn answer(&self, session: accountsapi::Session) -> Response {
        let max_age = u64::from(store::REFRESH_TTL_DAYS.unsigned_abs()) * 24 * 3600;
        let cookie = self.refresh_cookie(&session.refresh_token, max_age);
        let mut resp = Json(SignedIn {
            user_id: session.user_id,
            token: session.token,
            access_expires_in_secs: session.access_expires_in_secs,
        })
        .into_response();
        resp.headers_mut().append(header::SET_COOKIE, cookie);
        resp
    }

    /// Whether the settings name a client that can hold this page's sessions.
    async fn client_is_usable(&self) -> sqlx::Result<bool> {
        let client = self.svc.store.client(&self.config.client_id).await?;
        Ok(client.is_some_and(|c| {
            !c.confidential
                && [PASSWORD, GUEST, REFRESH_TOKEN]
                    .iter()
                    .all(|grant| c.grant_types.iter().any(|g| g == grant))
        }))
    }

    /// The answer to a new sign-in, which ends the login the browser held before: its cookie is
    /// overwritten, so nothing could use or end that login from here again.
    async fn signed_in(&self, jar: &CookieJar, session: accountsapi::Session) -> Response {
        if let Some(old) = held_token(jar) {
            if end_login(&self.svc, &self.config.client_id, &old).await.is_err() {
                tracing::error!("shop sign-in: the replaced session was not ended and lives until it expires");
            }
        }
        self.answer(session)
    }

    /// The user whose access token the request bears.
    async fn caller(&self, what: &str, headers: &HeaderMap) -> Result<String, Error> {
        let not_signed_in = || Error::unauthorized("not signed in");
        let token = bearer(headers).ok_or_else(not_signed_in)?;
        match self.svc.tokens.verify_access(&token).await {
            Ok(claims) => Ok(claims.ok_or_else(not_signed_in)?.sub),
            Err(e) => {
                tracing::error!("shop {what}: access token verification failed: {e:#}");
                Err(Error::unavailable("try again"))
            }
        }
    }

    async fn mail_verification(&self, request: &CountedRequest) -> Result<(), Error> {
        self.svc
            .mail_verification_link(request, &self.config.base_url, &self.config.verification_quota)
            .await
    }

    /// Mails a verification link to the contact email of a user who just registered, by a task of its own, so it can
    /// neither fail nor delay the registration.
    fn mail_registered(self: &Arc<Self>, user_id: String) {
        const MAIL: &str = "registration mail";
        let Ok(slot) = self.verification_slots.clone().try_acquire_owned() else {
            tracing::warn!("shop {MAIL}: too many at once, no mail was sent");
            return;
        };
        let shop = self.clone();
        mail_later(slot, MAIL, async move {
            match shop.svc.count_verification_request(&user_id).await? {
                Some(request) => shop.mail_verification(&request).await,
                None => Ok(()),
            }
        });
    }

    /// Mints through `mint` for the shop's client, recording the caller's browser and address.
    async fn mint<F>(&self, what: &str, peer: SocketAddr, headers: &HeaderMap, jar: &CookieJar, mint: F) -> Response
    where
        F: AsyncFnOnce(LoginClient<'_>) -> Result<accountsapi::Session, Error>,
    {
        let ip = self.limiter.client_ip(peer, headers).to_string();
        let client = LoginClient {
            client_id: &self.config.client_id,
            user_agent: headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()),
            ip: Some(&ip),
            must_refresh: true,
        };
        match mint(client).await {
            Ok(session) => self.signed_in(jar, session).await,
            Err(e) => refused(what, e),
        }
    }
}

#[derive(Deserialize)]
struct RegisterBody {
    email: String,
    password: String,
    #[serde(default)]
    display_name: String,
    #[serde(default, deserialize_with = "present")]
    language: Option<String>,
}

/// No public name: the guest has one, and it stays.
#[derive(Deserialize)]
struct RegisterGuestBody {
    email: String,
    password: String,
    language: String,
}

/// A field that may be missing but, unlike a plain `Option`, not `null`.
fn present<'de, D: serde::Deserializer<'de>>(field: D) -> Result<Option<String>, D::Error> {
    String::deserialize(field).map(Some)
}

#[derive(Deserialize)]
struct LoginBody {
    email: String,
    password: String,
}

#[derive(Deserialize)]
struct PasswordBody {
    current_password: String,
    new_password: String,
}

#[derive(Deserialize)]
struct ResetRequestBody {
    email: String,
}

#[derive(Deserialize)]
struct ResetBody {
    token: String,
    new_password: String,
}

#[derive(Deserialize)]
struct VerifyBody {
    token: String,
}

#[derive(Deserialize)]
struct EmptyBody {}

/// Part of many emoji, and the one character [`is_hidden`] tells that a public name may hold.
const EMOJI_JOINER: char = '\u{200d}';

/// Whether `c` shows nothing, or only a blank, in a name that may hold it: joiners, fillers, variation selectors and
/// tags, which emoji and some scripts need.
fn is_unseen(c: char) -> bool {
    matches!(c, EMOJI_JOINER | '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// The public name of a new customer: the one given, else a neutral one. A name holding the email is
/// refused, since other users see it.
fn public_name(given: &str, email: &str) -> Result<String, Error> {
    let name = given.trim();
    if name.is_empty() {
        return Ok(format!("customer:{}", oidc::short_id(&guest::new_subject())));
    }
    if name.chars().any(|c| c != EMOJI_JOINER && is_hidden(c)) {
        return Err(Error::invalid(
            "display name cannot contain control or invisible characters",
        ));
    }
    let seen = name.replace(is_unseen, "");
    if seen.trim().is_empty() {
        return Err(Error::invalid("display name cannot be invisible"));
    }
    if seen.to_ascii_lowercase().contains(&email.replace(is_unseen, "")) {
        return Err(Error::invalid("display name cannot contain the email"));
    }
    Ok(name.to_string())
}

/// `email` normalised, when mail can go to it and `language` is one a customer may have.
fn registration_email(email: &str, language: Option<&str>) -> Result<String, Error> {
    let email = normalize_email(email);
    if !is_email(&email) {
        return Err(Error::invalid("not an email address"));
    }
    if language.is_some_and(|l| !accountsapi::CUSTOMER_LANGUAGES.contains(&l)) {
        return Err(Error::invalid("unknown language"));
    }
    Ok(email)
}

/// Registers and signs in.
async fn register(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    let form: RegisterBody = match parse(&body) {
        Ok(form) => form,
        Err(e) => return refused("register", e),
    };
    let email = match registration_email(&form.email, form.language.as_deref()) {
        Ok(email) => email,
        Err(e) => return refused("register", e),
    };
    let name = match public_name(&form.display_name, &email) {
        Ok(name) => name,
        Err(e) => return refused("register", e),
    };
    shop.mint("register", peer, &headers, &jar, async |client| {
        let session = shop
            .svc
            .register_for(email, form.password, name, form.language.as_deref(), client)
            .await?;
        shop.mail_registered(session.user_id.clone());
        Ok(session)
    })
    .await
}

/// Makes the bearer, a guest, an account with an email and a password: the same user, in a new session, the only
/// one left. A refusal leaves the guest and their session as they were.
async fn register_guest(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    const WHAT: &str = "guest registration";
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    let caller = match shop.caller(WHAT, &headers).await {
        Ok(caller) => caller,
        Err(e) => return refused(WHAT, e),
    };
    let form: RegisterGuestBody = match parse(&body) {
        Ok(form) => form,
        Err(e) => return refused(WHAT, e),
    };
    let email = match registration_email(&form.email, Some(&form.language)) {
        Ok(email) => email,
        Err(e) => return refused(WHAT, e),
    };
    shop.mint(WHAT, peer, &headers, &jar, async |client| {
        let registered = shop
            .svc
            .register_guest(&caller, &email, form.password, &form.language, client)
            .await?;
        if !registered.email_verified {
            shop.mail_registered(registered.session.user_id.clone());
        }
        Ok(registered.session)
    })
    .await
}

async fn login(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    let form: LoginBody = match parse(&body) {
        Ok(form) => form,
        Err(e) => return refused("sign-in", e),
    };
    shop.mint("sign-in", peer, &headers, &jar, async |client| {
        shop.svc.login_for(form.email, form.password, client).await
    })
    .await
}

/// A guest signs in once: its device secret is dropped, since it is a credential too and no script may
/// hold one. The cookie is all that keeps the guest.
async fn create_guest(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    if let Err(e) = parse::<EmptyBody>(&body) {
        return refused("guest", e);
    }
    shop.mint("guest", peer, &headers, &jar, async |client| {
        let guest = shop.svc.create_guest_for(client).await?;
        Ok(accountsapi::Session {
            user_id: guest.user_id,
            token: guest.token,
            refresh_token: guest.refresh_token,
            access_expires_in_secs: guest.access_expires_in_secs,
        })
    })
    .await
}

/// Rotates the cookie's token. The page cannot see the cookie, so every signed-out visit asks here
/// once: no cookie is a 401 that costs neither the limiter nor the database.
async fn refresh(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    if let Err(e) = parse::<EmptyBody>(&body) {
        return refused("refresh", e);
    }
    let Some(token) = held_token(&jar) else {
        return not_signed_in();
    };
    if shop.limiter.exhausted(peer, &headers) {
        return limited();
    }
    let presenter = RefreshPresenter::Client(&shop.config.client_id);
    match shop.svc.refresh_as(token, presenter).await {
        Ok(session) => shop.answer(session),
        Err(e) if e.status == Status::Unauthorized => {
            if e.msg != accountsapi::ACCOUNT_SUSPENDED {
                shop.limiter.charge(peer, &headers);
                match shop.client_is_usable().await {
                    Ok(true) => {}
                    Ok(false) => log_client_fault("refresh"),
                    Err(e) => tracing::error!(err = %e, "shop refresh: the client could not be read"),
                }
            }
            shop.clear_cookie(not_signed_in())
        }
        Err(e) => refused("refresh", e),
    }
}

/// Changes the bearer's password. Every session of the user ends, this page's included, and the answer is
/// a new one. A 401 is about the bearer or a suspended account; a wrong current password is a 403.
async fn change_password(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    const WHAT: &str = "password change";
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    let caller = match shop.caller(WHAT, &headers).await {
        Ok(caller) => caller,
        Err(e) => return refused(WHAT, e),
    };
    let form: PasswordBody = match parse(&body) {
        Ok(form) => form,
        Err(e) => return refused(WHAT, e),
    };
    shop.mint(WHAT, peer, &headers, &jar, async |client| {
        shop.svc
            .change_password(&caller, form.current_password, form.new_password, client)
            .await
    })
    .await
}

/// Asks for a mail with a reset link. The answer is the same for every address, and it is given before any work on
/// the address starts.
async fn request_reset(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    const WHAT: &str = "password reset request";
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    let form: ResetRequestBody = match parse(&body) {
        Ok(form) => form,
        Err(e) => return refused(WHAT, e),
    };
    let email = normalize_email(&form.email);
    if !is_email(&email) {
        return refused(WHAT, Error::invalid("not an email address"));
    }
    let Ok(slot) = shop.reset_slots.clone().try_acquire_owned() else {
        return refused(WHAT, Error::unavailable("too many reset requests"));
    };
    mail_later(slot, WHAT, async move {
        shop.svc.mail_reset_link(&email, &shop.config.base_url).await
    });
    StatusCode::ACCEPTED.into_response()
}

/// Asks for a mail that verifies the bearer's contact email. A refusal is about the bearer's own profile. That the
/// address has no quota left is not told: it would show that someone else, its owner perhaps, asked for mails. That
/// the bearer's own is used up is, since only their requests spend it.
async fn request_verification(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    const WHAT: &str = "verification request";
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    let caller = match shop.caller(WHAT, &headers).await {
        Ok(caller) => caller,
        Err(e) => return refused(WHAT, e),
    };
    if let Err(e) = parse::<EmptyBody>(&body) {
        return refused(WHAT, e);
    }
    if let Err(e) = shop.svc.check_verifiable(&caller).await {
        return refused(WHAT, e);
    }
    let Ok(slot) = shop.verification_slots.clone().try_acquire_owned() else {
        return refused(WHAT, Error::unavailable("too many verification requests"));
    };
    let request = match shop.svc.count_verification_request(&caller).await {
        Ok(Some(request)) => request,
        Ok(None) => return own_mails_used_up(),
        Err(e) => return refused(WHAT, e),
    };
    mail_later(slot, WHAT, async move { shop.mail_verification(&request).await });
    StatusCode::ACCEPTED.into_response()
}

/// Verifies a contact email through a mailed token. It needs no session: the link may open in another browser.
async fn verify_email(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    const WHAT: &str = "email verification";
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    let form: VerifyBody = match parse(&body) {
        Ok(form) => form,
        Err(e) => return refused(WHAT, e),
    };
    if !well_formed_token(&form.token) {
        return refused(WHAT, dead_link());
    }
    match shop.svc.verify_email_by_token(&form.token).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => refused(WHAT, e),
    }
}

/// Sets a new password through a mailed token and signs nobody in. The cookie stays as it is: it may be another
/// account's, and a session of this one is over.
async fn reset_password(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    const WHAT: &str = "password reset";
    if !shop.limiter.allow(peer, &headers) {
        return limited();
    }
    let form: ResetBody = match parse(&body) {
        Ok(form) => form,
        Err(e) => return refused(WHAT, e),
    };
    if !well_formed_token(&form.token) {
        return refused(WHAT, dead_link());
    }
    match shop.svc.reset_password_by_token(&form.token, form.new_password).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => refused(WHAT, e),
    }
}

/// Ends the cookie's login and clears the cookie; a browser with no live login is signed out already.
/// A failure keeps the cookie, so the page can try again.
async fn logout(
    State(shop): State<Arc<Shop>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    if let Err(e) = parse::<EmptyBody>(&body) {
        return refused("logout", e);
    }
    if let Some(token) = held_token(&jar) {
        if shop.limiter.exhausted(peer, &headers) {
            return limited();
        }
        match end_login(&shop.svc, &shop.config.client_id, &token).await {
            Ok(true) => {}
            Ok(false) => shop.limiter.charge(peer, &headers),
            Err(_) => {
                return refusal(StatusCode::SERVICE_UNAVAILABLE, Status::Unavailable, "sign-out failed");
            }
        }
    }
    shop.clear_cookie(StatusCode::NO_CONTENT.into_response())
}
