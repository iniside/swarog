//! The operator session and login layer: the per-request `AdminState` the admin
//! routers share, the session/CSRF gate, login and logout with their cookie flags,
//! and the login lockout and backoff plumbing.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use base64::Engine as _;
use bus::{AnyTx, Bus};
use ipnet::IpNet;
use rand::RngCore as _;
use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::engine;
use crate::{
    asset, font, ADMIN_JS, BUNDLE_CSS, CSS, FONTS_CSS, HTMX_JS, INTER_BOLD, INTER_MEDIUM, INTER_REGULAR, JS,
    PORTAL_CSS, TOKENS_CSS,
};

/// The session cookie name.
pub(crate) const SESSION_COOKIE: &str = "admin_session";

/// Session lifetime: 12 hours, mirrored in the cookie's `Max-Age` and the row's
/// `expires_at`.
const SESSION_TTL_SECS: i64 = 43_200;

/// Consecutive-failure thresholds — asymmetric: the per-user row locks first (5),
/// the per-IP row is a coarse many-usernames sweep net (20).
pub(crate) const USER_LOCK_THRESHOLD: i32 = 5;
const IP_LOCK_THRESHOLD: i32 = 20;

/// Lockout backoff ceiling: `least(2^fails, 900)` seconds.
const MAX_BACKOFF_SECS: i64 = 900;

/// The ONE body every failed login answers with — wrong password, unknown user, and
/// locked are indistinguishable (no username/lock oracle).
pub(crate) const GENERIC_LOGIN_ERROR: &str = "Invalid credentials.";

/// How long a show-once reveal stays redeemable, enforced as a `created_at` predicate
/// in SQL, not an in-process clock.
pub(crate) const REVEAL_TTL: Duration = Duration::from_secs(300);

/// Per-request admin state captured by the router closures. The pool backs the
/// per-request session check + login flow; the bus appends the durable
/// `admin.action` trail.
pub(crate) struct AdminState {
    pub(crate) env: minijinja::Environment<'static>,
    pub(crate) pool: PgPool,
    pub(crate) bus: Arc<Bus>,
    /// `ADMIN_OPEN=1`: sessions AND CSRF disabled (deliberately open local portal).
    pub(crate) open: bool,
    /// Cookie `Secure` flag (default ON; `ADMIN_COOKIE_SECURE=0` opts out).
    pub(crate) cookie_secure: bool,
    /// `ADMIN_DEPLOYMENT_NAME`, read once at init; `None` draws "—".
    pub(crate) deployment: Option<String>,
    /// Trusted-proxy CIDRs for the client-IP walk (lockout `ip:<addr>` subject).
    pub(crate) trusted: Vec<IpNet>,
    pub(crate) login_slots: Arc<Semaphore>,
    pub(crate) argon_permits: Arc<Semaphore>,
    pub(crate) login_limiter: Arc<httpmw::IpLimiter>,
    /// Request-path cadence only for bounded stale `login_attempts` row GC. Limiter
    /// bucket reclamation belongs exclusively to `IpLimiter`'s background reaper.
    pub(crate) login_attempt_gc_requests: AtomicU64,
    pub(crate) verifier: Arc<dyn crate::PasswordVerifier>,
}

enum LoginOutcome {
    Success { username: String, token: String },
    Denied,
}

/// Builds the `/admin` router. The static assets are ungated (they leak nothing). The
/// security-headers layer wraps THIS router only.
pub(crate) fn router(state: Arc<AdminState>) -> Router {
    Router::new()
        .route("/admin/assets/tokens.css", get(|| asset(CSS, TOKENS_CSS)))
        .route("/admin/assets/fonts.css", get(|| asset(CSS, FONTS_CSS)))
        .route("/admin/assets/fonts/Inter-Regular.woff2", get(|| font(INTER_REGULAR)))
        .route("/admin/assets/fonts/Inter-Medium.woff2", get(|| font(INTER_MEDIUM)))
        .route("/admin/assets/fonts/Inter-Bold.woff2", get(|| font(INTER_BOLD)))
        .route("/admin/assets/bundle.css", get(|| asset(CSS, BUNDLE_CSS)))
        .route("/admin/assets/portal.css", get(|| asset(CSS, PORTAL_CSS)))
        .route("/admin/assets/admin.js", get(|| asset(JS, ADMIN_JS)))
        .route("/admin/assets/htmx.min.js", get(|| asset(JS, HTMX_JS)))
        .route("/admin/login", get(login_page).post(login_submit))
        .route("/admin/logout", post(logout))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// Hardening headers on every admin response: `default-src 'self'` and
/// `frame-ancestors 'none'`, widened only for the templates' inline `style=` attributes.
pub(crate) async fn security_headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    resp
}

// ---------------------------------------------------------------------------
// Auth: session gate, login/logout, lockout
// ---------------------------------------------------------------------------

/// The verified request identity: the session's user (or the "Local Admin" placeholder
/// when `ADMIN_OPEN=1`), the session's CSRF token (empty when open), and the stored digest
/// of the session token (logout deletes its row).
pub(crate) struct Authed {
    pub(crate) username: String,
    pub(crate) csrf: String,
    token_key: String,
}

impl Authed {
    fn open() -> Authed {
        Authed {
            username: "local-admin".into(),
            csrf: String::new(),
            token_key: String::new(),
        }
    }
}

impl AdminState {
    /// The session gate. `ADMIN_OPEN=1` bypasses entirely; otherwise the
    /// `admin_session` cookie must match a live `admin.sessions` row. A miss is a
    /// 303 → `/admin/login` for a page GET, a 401 for a POST.
    pub(crate) async fn gate(&self, jar: &CookieJar, is_post: bool) -> Result<Authed, Box<Response>> {
        if self.open {
            return Ok(Authed::open());
        }
        let Some(token_key) = jar.get(SESSION_COOKIE).map(|c| token_digest(c.value())) else {
            return Err(Box::new(deny(is_post)));
        };
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT username, csrf_token FROM admin.sessions WHERE token = $1 AND expires_at > now()")
                .bind(&token_key)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| {
                    tracing::error!(err = %e, "admin session lookup failed");
                    Box::new((StatusCode::INTERNAL_SERVER_ERROR, "session check failed").into_response())
                })?;
        match row {
            Some((username, csrf)) => Ok(Authed {
                username,
                csrf,
                token_key,
            }),
            None => Err(Box::new(deny(is_post))),
        }
    }

    /// CSRF check for mutating posts: `_csrf` in the form body must equal the
    /// session's token (constant-time). Skipped entirely under `ADMIN_OPEN=1`.
    pub(crate) fn check_csrf(&self, authed: &Authed, body: &[(String, String)]) -> Option<Response> {
        if self.open {
            return None;
        }
        let sent = engine::actions::first(body, engine::actions::FIELD_CSRF).unwrap_or("");
        if ct_eq(sent.as_bytes(), authed.csrf.as_bytes()) {
            None
        } else {
            Some((StatusCode::FORBIDDEN, "invalid csrf token").into_response())
        }
    }

    /// Resolves the trustworthy client IP: the connection peer, honoring every
    /// `X-Forwarded-For` line only when the peer is a trusted proxy
    /// (`TRUSTED_PROXY_CIDRS` — the same walk the app-level rate limiter uses).
    fn resolve_ip(&self, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
        httpmw::client_ip(peer.ip(), headers, &self.trusted)
    }

    /// Appends the one `admin.action` event of a control-plane invoke attempt, whose
    /// `detail` states the outcome, in its own small tx: never atomic with the provider's
    /// write, which may commit in another process.
    pub(crate) async fn emit_action(&self, evt: &controlplane::events::AdminAction) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &controlplane::events::ACTION, evt)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn cleanup_login_attempts(&self) {
        let result = sqlx::query(
            "WITH stale AS (
               SELECT ctid FROM admin.login_attempts
               WHERE updated_at < now() - interval '24 hours'
                 AND (locked_until IS NULL OR locked_until <= now())
               ORDER BY updated_at LIMIT 256 FOR UPDATE SKIP LOCKED
             )
             DELETE FROM admin.login_attempts a USING stale WHERE a.ctid = stale.ctid",
        )
        .execute(&self.pool)
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, "admin login-attempt cleanup failed");
        }
    }

    async fn authenticate_and_mint(
        &self,
        username: String,
        submitted: String,
        ip: IpAddr,
        valid_input: bool,
        argon: OwnedSemaphorePermit,
    ) -> anyhow::Result<LoginOutcome> {
        const LOCK_NAMESPACE: i64 = 4_702_968_888_123_215_687;
        let effective_username = if valid_input {
            username.clone()
        } else {
            "<invalid>".to_string()
        };
        let user_subject = format!("user:{effective_username}");
        let ip_subject = format!("ip:{ip}");
        let mut subjects = [user_subject.clone(), ip_subject.clone()];
        subjects.sort();

        let mut tx = self.pool.begin().await?;
        let result: anyhow::Result<LoginOutcome> = async {
            for subject in &subjects {
                sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, $2))")
                    .bind(subject)
                    .bind(LOCK_NAMESPACE)
                    .execute(&mut *tx)
                    .await?;
            }

            let locked: (bool,) = sqlx::query_as(
                "SELECT EXISTS (SELECT 1 FROM admin.login_attempts
             WHERE subject = ANY($1) AND locked_until > now())",
            )
            .bind(&subjects)
            .fetch_one(&mut *tx)
            .await?;
            let row: Option<(String,)> = if valid_input {
                sqlx::query_as("SELECT pass_hash FROM admin.users WHERE username = $1")
                    .bind(&effective_username)
                    .fetch_optional(&mut *tx)
                    .await?
            } else {
                None
            };
            let known_user = row.is_some();
            let (hash, candidate) = if locked.0 || !valid_input || !known_user {
                (crate::DUMMY_HASH.clone(), "admin-invalid-credentials".to_string())
            } else {
                (row.expect("known row").0, submitted)
            };
            let verifier = self.verifier.clone();
            // The argon permit MUST live inside the blocking closure: spawn_blocking is
            // not cancelled when its JoinHandle drops, so a permit held in this async
            // frame would be released on client disconnect while the detached 64 MiB
            // hash keeps running — defeating the RAM cap.
            let verified = tokio::task::spawn_blocking(move || {
                let _permit = argon;
                verifier.verify(&hash, &candidate)
            })
            .await
            .map_err(|error| anyhow::anyhow!("admin password verifier task failed: {error}"))?;
            let ok = verified && known_user && valid_input && !locked.0;

            if locked.0 {
                return Ok(LoginOutcome::Denied);
            }
            if !ok {
                let failures = if known_user && valid_input {
                    vec![
                        (&user_subject, USER_LOCK_THRESHOLD, true),
                        (&ip_subject, IP_LOCK_THRESHOLD, false),
                    ]
                } else {
                    vec![(&ip_subject, IP_LOCK_THRESHOLD, false)]
                };
                for (subject, threshold, is_user) in failures {
                    let (fails,): (i32,) = sqlx::query_as(
                        "INSERT INTO admin.login_attempts (subject, fails) VALUES ($1, 1)
                 ON CONFLICT (subject) DO UPDATE
                 SET fails = admin.login_attempts.fails + 1, updated_at = now()
                 RETURNING fails",
                    )
                    .bind(subject)
                    .fetch_one(&mut *tx)
                    .await?;
                    if fails >= threshold {
                        let backoff = backoff_secs(fails);
                        sqlx::query(
                            "UPDATE admin.login_attempts
                     SET locked_until = now() + ($2::float8) * interval '1 second'
                     WHERE subject = $1",
                        )
                        .bind(subject)
                        .bind(backoff as f64)
                        .execute(&mut *tx)
                        .await?;
                        if is_user && fails == threshold {
                            let evt = controlplane::events::AdminAction {
                                actor: username.to_string(),
                                action: "login-locked".into(),
                                target: subject.clone(),
                                detail: format!("{fails} consecutive failures; locked for {backoff}s"),
                            };
                            self.bus
                                .emit_tx(AnyTx::new(&mut *tx), &controlplane::events::ACTION, &evt)
                                .await?;
                        }
                    }
                }
                return Ok(LoginOutcome::Denied);
            }

            sqlx::query("DELETE FROM admin.login_attempts WHERE subject = ANY($1)")
                .bind(&subjects)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM admin.sessions WHERE expires_at <= now()")
                .execute(&mut *tx)
                .await?;
            let token = new_token();
            let csrf = new_token();
            sqlx::query(
                "INSERT INTO admin.sessions (token, username, csrf_token, expires_at)
             VALUES ($1, $2, $3, now() + ($4::float8) * interval '1 second')",
            )
            .bind(token_digest(&token))
            .bind(&username)
            .bind(&csrf)
            .bind(SESSION_TTL_SECS as f64)
            .execute(&mut *tx)
            .await?;
            let evt = controlplane::events::AdminAction {
                actor: username.clone(),
                action: "login-succeeded".into(),
                target: user_subject,
                detail: format!("ip:{ip}"),
            };
            self.bus
                .emit_tx(AnyTx::new(&mut *tx), &controlplane::events::ACTION, &evt)
                .await?;
            Ok(LoginOutcome::Success { username, token })
        }
        .await;
        match result {
            Ok(outcome) => {
                tx.commit().await?;
                Ok(outcome)
            }
            Err(error) => {
                if let Err(rollback_error) = tx.rollback().await {
                    tracing::error!(%rollback_error, "admin security transaction rollback failed");
                }
                Err(error)
            }
        }
    }
}

/// The session-miss response: page GETs bounce to the login form, POSTs get a bare
/// 401 (a browser form never posts without having loaded a page first).
fn deny(is_post: bool) -> Response {
    if is_post {
        (StatusCode::UNAUTHORIZED, "unauthorized").into_response()
    } else {
        see_other("/admin/login")
    }
}

/// `least(2^fails, 900)` seconds, overflow-safe.
pub(crate) fn backoff_secs(fails: i32) -> i64 {
    if !(0..=9).contains(&fails) {
        return MAX_BACKOFF_SECS;
    }
    (1i64 << fails).min(MAX_BACKOFF_SECS)
}

/// A fresh opaque token: 32 random bytes, base64url without padding (43 chars).
pub(crate) fn new_token() -> String {
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// The stored form of a bearer token (`admin.sessions.token`, `admin.reveals.token`):
/// SHA-256 hex, so a database read yields no usable cookie or reveal link.
pub(crate) fn token_digest(raw: &str) -> String {
    engine::actions::sha256_hex(&[raw])
}

/// Deletes up to [`BATCH`](crate::sweep::BATCH) expired reveals, skipping a locked one, and
/// returns how many. Best-effort: a failure is logged and counts as none.
pub(crate) async fn prune_expired_reveals(pool: &PgPool) -> u64 {
    let sql = format!(
        "DELETE FROM admin.reveals WHERE token = ANY(ARRAY( \
             SELECT token FROM admin.reveals WHERE created_at <= now() - interval '{} seconds' \
             ORDER BY created_at LIMIT {} FOR UPDATE SKIP LOCKED))",
        REVEAL_TTL.as_secs(),
        crate::sweep::BATCH
    );
    match sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await {
        Ok(done) => done.rows_affected(),
        Err(err) => {
            tracing::warn!(%err, "admin reveal: expired-row prune failed");
            0
        }
    }
}

/// The `Set-Cookie` value minting a session (exact flags, no cookie-builder dep):
/// HttpOnly + SameSite=Strict + Path=/admin + Max-Age=12h, `Secure` per the knob.
fn session_set_cookie(token: &str, secure: bool) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/admin; Max-Age={SESSION_TTL_SECS}{secure}"
    ))
    .expect("cookie value is ASCII")
}

/// The clearing twin (logout): Max-Age=0 drops the cookie, `Secure` per the same knob.
fn clear_session_cookie(secure: bool) -> HeaderValue {
    if secure {
        HeaderValue::from_static("admin_session=; HttpOnly; SameSite=Strict; Path=/admin; Max-Age=0; Secure")
    } else {
        HeaderValue::from_static("admin_session=; HttpOnly; SameSite=Strict; Path=/admin; Max-Age=0")
    }
}

pub(crate) fn see_other(loc: &str) -> Response {
    (
        StatusCode::SEE_OTHER,
        [(
            header::LOCATION,
            HeaderValue::from_str(loc).unwrap_or_else(|_| HeaderValue::from_static("/admin")),
        )],
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Handlers: login / logout
// ---------------------------------------------------------------------------

/// The login form view model.
#[derive(Serialize)]
struct LoginView {
    error: String,
}

/// Renders the login page. Every FAILED login funnels here with the SAME
/// `GENERIC_LOGIN_ERROR` + 401 — wrong password, unknown user, and locked produce
/// byte-identical bodies. (The locked path does skip the 1-2 attempt-row writes,
/// a marginal sub-millisecond, non-body timing asymmetry we accept.)
fn render_login(st: &AdminState, status: StatusCode, error: &str) -> Response {
    let view = LoginView { error: error.into() };
    match st.env.get_template("login.html").and_then(|t| t.render(&view)) {
        Ok(html) => (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response(),
        Err(e) => {
            tracing::error!(err = %e, "admin login render failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "render failed").into_response()
        }
    }
}

/// `GET /admin/login` — the form; an already-authenticated (or open) visitor is
/// bounced straight to the portal.
async fn login_page(State(st): State<Arc<AdminState>>, jar: CookieJar) -> Response {
    match st.gate(&jar, false).await {
        Ok(_) => see_other("/admin"),
        Err(_) => render_login(&st, StatusCode::OK, ""),
    }
}

/// `POST /admin/login` — the whole flow: trusted-proxy client IP → lockout check
/// (user 5 / IP 20) → argon2 verify (dummy hash for unknown users) → on failure
/// increment + maybe lock (+ durable `login-locked`), generic 401; on success reset
/// the attempt rows, GC expired sessions, mint the session + emit `login-succeeded`
/// in ONE tx, set the cookie, 303 → `/admin`.
async fn login_submit(
    State(st): State<Arc<AdminState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(body): Form<HashMap<String, String>>,
) -> Response {
    if st.open {
        return see_other("/admin"); // no sessions to mint on an open portal
    }
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"cross-site"))
    {
        return (StatusCode::FORBIDDEN, "cross-site login refused").into_response();
    }
    let raw_username = body.get("username").map(String::as_str).unwrap_or("");
    let submitted = body.get("password").cloned().unwrap_or_default();
    let ip = st.resolve_ip(peer, &headers);
    if !st.login_limiter.allow(ip) {
        return too_many_logins();
    }
    let gc_request = st.login_attempt_gc_requests.fetch_add(1, Ordering::Relaxed);
    let Ok(_slot) = st.login_slots.clone().try_acquire_owned() else {
        return too_many_logins();
    };
    if gc_request % 256 == 255 {
        st.cleanup_login_attempts().await;
    }
    let Ok(argon) = st.argon_permits.clone().acquire_owned().await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "login failed").into_response();
    };
    // Route trim + cap through the SAME authority the CLI uses (`normalize_username`)
    // so login and adminctl agree bit-for-bit; a rejection here maps to
    // `valid_input=false` and `authenticate_and_mint` still burns the dummy-hash
    // argon2 verify below (no username-validity timing oracle) exactly as before.
    let (username, username_valid) = match crate::normalize_username(raw_username) {
        Ok(name) => (name, true),
        Err(_) => (String::new(), false),
    };
    let valid_input = username_valid && crate::password_within_cap(&submitted);
    match st
        .authenticate_and_mint(username, submitted, ip, valid_input, argon)
        .await
    {
        Ok(LoginOutcome::Success { username, token }) => {
            tracing::debug!(%username, "admin login succeeded");
            let mut resp = see_other("/admin");
            resp.headers_mut()
                .insert(header::SET_COOKIE, session_set_cookie(&token, st.cookie_secure));
            resp
        }
        Ok(LoginOutcome::Denied) => render_login(&st, StatusCode::UNAUTHORIZED, GENERIC_LOGIN_ERROR),
        Err(error) => {
            tracing::error!(%error, "admin login transaction failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "login failed").into_response()
        }
    }
}

fn too_many_logins() -> Response {
    let mut response = (StatusCode::TOO_MANY_REQUESTS, "too many login attempts").into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

/// `POST /admin/logout` — session + CSRF gated; deletes the session row and appends
/// the durable `logout` in ONE tx, clears the cookie, 303 → `/admin/login`.
async fn logout(
    State(st): State<Arc<AdminState>>,
    jar: CookieJar,
    Form(body): Form<Vec<(String, String)>>,
) -> Response {
    let authed = match st.gate(&jar, true).await {
        Ok(a) => a,
        Err(resp) => return *resp,
    };
    if st.open {
        return see_other("/admin"); // no session to end
    }
    if let Some(resp) = st.check_csrf(&authed, &body) {
        return resp;
    }

    let ended: anyhow::Result<()> = async {
        let mut tx = st.pool.begin().await?;
        sqlx::query("DELETE FROM admin.sessions WHERE token = $1")
            .bind(&authed.token_key)
            .execute(&mut *tx)
            .await?;
        let evt = controlplane::events::AdminAction {
            actor: authed.username.clone(),
            action: "logout".into(),
            target: format!("user:{}", authed.username),
            detail: String::new(),
        };
        st.bus
            .emit_tx(AnyTx::new(&mut *tx), &controlplane::events::ACTION, &evt)
            .await?;
        tx.commit().await?;
        Ok(())
    }
    .await;
    if let Err(e) = ended {
        tracing::error!(err = %e, "admin logout failed");
        return (StatusCode::INTERNAL_SERVER_ERROR, "logout failed").into_response();
    }

    let mut resp = see_other("/admin/login");
    resp.headers_mut()
        .insert(header::SET_COOKIE, clear_session_cookie(st.cookie_secure));
    resp
}

/// Length-checked constant-time byte compare (Go's `subtle.ConstantTimeCompare`):
/// differing lengths are unequal, equal lengths compared without an early exit.
/// Used for the CSRF token check.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}
