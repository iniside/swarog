//! Admin tests. The pure helpers run with no DB. The session-auth matrix —
//! login/lockout/CSRF/logout/cookie flags plus the durable `admin.action` emits — targets
//! the local Postgres (the test DB) and gets its pool from `testdb`: an unreachable
//! cluster FAILS the run.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use lifecycle::Context;
use tower::ServiceExt as _; // for `oneshot`

use super::*;

const DEFAULT_DSN: &str =
    "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

// ---- shared helpers -----------------------------------------------------------

fn login_reaper_is_owned(admin: &Admin) -> bool {
    admin
        .login_reaper
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some()
}

#[tokio::test]
async fn login_reaper_stops_and_restarts_without_clock_coordination() {
    let admin = Admin::new();
    assert!(
        admin
            .login_limiter
            .set(httpmw::IpLimiter::new("admin_login", 5.0, 20))
            .is_ok()
    );
    let ctx = Context::new();

    admin.start_login_reaper().unwrap();
    assert!(login_reaper_is_owned(&admin));
    admin.stop(&ctx).await.unwrap();
    assert!(!login_reaper_is_owned(&admin));

    admin.start_login_reaper().unwrap();
    assert!(login_reaper_is_owned(&admin));
    admin.stop(&ctx).await.unwrap();
    assert!(!login_reaper_is_owned(&admin));
}

// ---- env-knob parsing (dev knobs, explicit-only conventions) ------------------

/// Serializes the env-mutating tests below — the knobs are process-global.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Runs `f` with the given env var set (or cleared), restoring the prior value.
fn with_env(key: &str, val: Option<&str>, f: impl FnOnce()) {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let prev = std::env::var(key).ok();
    match val {
        Some(v) => std::env::set_var(key, v),
        None => std::env::remove_var(key),
    }
    f();
    match prev {
        Some(v) => std::env::set_var(key, v),
        None => std::env::remove_var(key),
    }
}

/// The startup read takes the name from `ADMIN_DEPLOYMENT_NAME` and from no other variable.
#[test]
fn deployment_name_is_read_from_its_variable() {
    with_env("ADMIN_DEPLOYMENT_NAME", Some(" emberline-prod "), || {
        assert_eq!(deployment_from_env().as_deref(), Some("emberline-prod"));
    });
    with_env("ADMIN_DEPLOYMENT_NAME", None, || assert_eq!(deployment_from_env(), None));
}

/// The deployment name is trimmed; unset and blank draw "—"; the subtitle carries the workspace version.
#[test]
fn deployment_name_and_subtitle() {
    assert_eq!(deployment_name(Some("  emberline-prod \n".to_string())).as_deref(), Some("emberline-prod"));
    assert_eq!(deployment_name(Some("   ".to_string())), None);
    assert_eq!(deployment_name(None), None);
    let v = env!("CARGO_PKG_VERSION");
    assert_eq!(dashboard_subtitle(Some("emberline-prod")), format!("emberline-prod · Swarog {v}"));
    assert_eq!(dashboard_subtitle(None), format!("— · Swarog {v}"));
}

/// `admin_open_explicitly_on` matches the apikeys/gateway truthy set, case-insensitively.
#[test]
fn admin_open_truthy_parsing() {
    for (val, want) in [
        (Some("1"), true),
        (Some("true"), true),
        (Some("ON"), true),
        (Some("TrUe"), true),
        (Some("0"), false),
        (Some("no"), false),
        (Some(""), false),
        (None, false),
    ] {
        with_env("ADMIN_OPEN", val, || {
            assert_eq!(admin_open_explicitly_on(), want, "ADMIN_OPEN={val:?}");
        });
    }
}

/// `ADMIN_COOKIE_SECURE` is fail-closed: Secure stays ON unless EXPLICITLY falsy.
#[test]
fn cookie_secure_knob_parsing() {
    for (val, want) in [
        (None, true),
        (Some("1"), true),
        (Some("yes"), true),
        (Some(""), true),
        (Some("0"), false),
        (Some("false"), false),
        (Some("OFF"), false),
    ] {
        with_env("ADMIN_COOKIE_SECURE", val, || {
            assert_eq!(cookie_secure_on(), want, "ADMIN_COOKIE_SECURE={val:?}");
        });
    }
}

#[test]
fn backoff_is_exponential_and_capped() {
    assert_eq!(backoff_secs(5), 32);
    assert_eq!(backoff_secs(6), 64);
    assert_eq!(backoff_secs(9), 512);
    assert_eq!(backoff_secs(10), 900);
    assert_eq!(backoff_secs(100), 900);
    assert_eq!(backoff_secs(-1), 900, "nonsense input stays at the cap, never panics");
}

/// The consistency table (C18): `normalize_username` and the login path's own
/// `!username.is_empty() && username_within_cap(...)` check on the TRIMMED value
/// must agree on every case, or a CLI-created account and the login handler could
/// disagree about which usernames are usable (the zombie-account defect).
#[test]
fn normalize_username_agrees_with_login_validity_check() {
    let cap = MAX_USERNAME_BYTES;
    let padded_at_cap = format!("  {}  ", "a".repeat(cap));
    let cases: &[(&str, &str)] = &[
        ("empty", ""),
        ("whitespace-only", "   "),
        ("exactly-at-cap", &"a".repeat(cap)),
        ("one-over-cap", &"a".repeat(cap + 1)),
        ("padded-under-cap", "  alice  "),
        ("padded-exactly-at-cap-after-trim", &padded_at_cap),
    ];
    for (label, input) in cases {
        let normalize_ok = normalize_username(input).is_ok();
        // Mirrors the OLD inline check `login_submit` used to run directly (now
        // routed through `normalize_username` too) — trim, then the same cap fn.
        let trimmed = input.trim();
        let login_ok = !trimmed.is_empty() && username_within_cap(trimmed);
        assert_eq!(
            normalize_ok, login_ok,
            "{label}: normalize_username()={normalize_ok} login-style check={login_ok} for {input:?}"
        );
    }
}

#[test]
fn normalize_username_trims_and_rejects_empty_or_over_cap() {
    assert_eq!(normalize_username("  alice  ").unwrap(), "alice");
    assert_eq!(normalize_username("bob").unwrap(), "bob");
    assert!(normalize_username("").is_err());
    assert!(normalize_username("   ").is_err());
    assert!(normalize_username(&"a".repeat(MAX_USERNAME_BYTES + 1)).is_err());
    assert!(normalize_username(&"a".repeat(MAX_USERNAME_BYTES)).is_ok(), "exactly at the cap is accepted");
}

#[test]
fn password_roundtrip() {
    let h = hash_password("hunter2").unwrap();
    assert!(verify_password(&h, "hunter2"), "correct password rejected");
    assert!(!verify_password(&h, "wrong"), "wrong password accepted");
    assert!(!verify_password("not-a-hash", "hunter2"), "garbage hash accepted");
}

// ============================================================================
// Live-Postgres integration: the session-auth matrix. One schema migration per
// test binary; each test uses unique usernames + a unique peer IP so parallel
// tests never share a lockout subject.
// ============================================================================

use testdb::test_pool;

/// Migrates BOTH the asyncevents plane and the admin schema; the DDL runners
/// serialize concurrent callers.
async fn ensure_schema(pool: &PgPool) {
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let ctx = Context::with_db(pool.clone());
    let admin = Admin::new();
    admin.register(&ctx).unwrap();
    admin.migrate(&ctx).await.unwrap();
}

/// A wired live state: real pool, real durable transport (`emit_tx` appends to
/// `asyncevents.events`).
async fn wired(pool: &PgPool, open: bool, cookie_secure: bool) -> (Context, Arc<AdminState>) {
    wired_with_verifier(pool, open, cookie_secure, Arc::new(ArgonVerifier)).await
}

async fn wired_with_verifier(
    pool: &PgPool,
    open: bool,
    cookie_secure: bool,
    verifier: Arc<dyn PasswordVerifier>,
) -> (Context, Arc<AdminState>) {
    ensure_schema(pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let st = Arc::new(AdminState {
        env: render::env().unwrap(),
        pool: pool.clone(),
        bus: ctx.bus().clone(),
        open,
        cookie_secure,
        deployment: None,
        trusted: Vec::new(),
        login_slots: Arc::new(tokio::sync::Semaphore::new(32)),
        argon_permits: Arc::new(tokio::sync::Semaphore::new(2)),
        login_limiter: httpmw::IpLimiter::new("admin_login", 1_000.0, 1_000),
        login_attempt_gc_requests: AtomicU64::new(0),
        verifier,
    });
    (ctx, st)
}

#[derive(Default)]
struct RecordingVerifier {
    calls: Mutex<Vec<(String, String)>>,
}

impl PasswordVerifier for RecordingVerifier {
    fn verify(&self, encoded: &str, password: &str) -> bool {
        self.calls.lock().unwrap().push((encoded.to_string(), password.to_string()));
        false
    }
}

/// Per-test unique suffix (parallel-safe, plus wall-clock so reruns never collide).
static UNIQ: AtomicU32 = AtomicU32::new(0);
fn uniq(prefix: &str) -> String {
    let n = UNIQ.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    format!("{prefix}-{t}-{n}")
}

async fn create_user(pool: &PgPool, username: &str, pass: &str) {
    let hash = hash_password(pass).unwrap();
    sqlx::query("INSERT INTO admin.users (username, pass_hash, role) VALUES ($1, $2, 'admin')")
        .bind(username)
        .bind(&hash)
        .execute(pool)
        .await
        .unwrap();
}

/// Test teardown: the user row (sessions CASCADE), its attempt rows, and its
/// durable events.
async fn cleanup_user(pool: &PgPool, username: &str) {
    let _ = sqlx::query("DELETE FROM admin.users WHERE username = $1")
        .bind(username)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM admin.login_attempts WHERE subject = $1")
        .bind(format!("user:{username}"))
        .execute(pool)
        .await;
    let _ = asyncevents::testing::cleanup_events(pool, "actor", username).await;
}

async fn cleanup_ip(pool: &PgPool, ip: &str) {
    let _ = sqlx::query("DELETE FROM admin.login_attempts WHERE subject = $1")
        .bind(format!("ip:{ip}"))
        .execute(pool)
        .await;
}

/// Counts `admin.action` rows by one payload key + the action value. Direct plane
/// SQL is sanctioned in test files (archcheck rule 14b exempts tests).
async fn action_rows(pool: &PgPool, key: &str, value: &str, action: &str) -> i64 {
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM asyncevents.events
         WHERE topic = 'admin.action' AND payload->>$1 = $2 AND payload->>'action' = $3",
    )
    .bind(key)
    .bind(value)
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap();
    n
}

/// Builds a form request with the ConnectInfo extension `app::run` injects in
/// production (`into_make_service_with_connect_info`).
fn form_req(method: &str, uri: &str, peer: &str, cookie: Option<&str>, body: Option<String>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    let mut req = match body {
        Some(body) => b
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let addr: SocketAddr = peer.parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    req
}

async fn send(st: &Arc<AdminState>, req: Request<Body>) -> Response {
    router(st.clone()).oneshot(req).await.unwrap()
}

async fn body_string(resp: Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

fn set_cookie(resp: &Response) -> String {
    resp.headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// Extracts the session token from a minting Set-Cookie value.
fn token_of(set_cookie: &str) -> String {
    set_cookie
        .strip_prefix("admin_session=")
        .and_then(|rest| rest.split(';').next())
        .unwrap_or_default()
        .to_string()
}

fn location_of(resp: &Response) -> String {
    resp.headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

async fn post_login(st: &Arc<AdminState>, peer: &str, user: &str, pass: &str) -> Response {
    send(
        st,
        form_req(
            "POST",
            "/admin/login",
            peer,
            None,
            Some(format!("username={user}&password={pass}")),
        ),
    )
    .await
}

async fn csrf_of(pool: &PgPool, token: &str) -> String {
    let (csrf,): (String,) =
        sqlx::query_as("SELECT csrf_token FROM admin.sessions WHERE token = $1")
            .bind(token)
            .fetch_one(pool)
            .await
            .unwrap();
    csrf
}

async fn attempts_row(pool: &PgPool, subject: &str) -> Option<(i32, bool)> {
    sqlx::query_as(
        "SELECT fails, locked_until IS NOT NULL FROM admin.login_attempts WHERE subject = $1",
    )
    .bind(subject)
    .fetch_optional(pool)
    .await
    .unwrap()
}

// ---- the matrix -----------------------------------------------------------------

/// Login success: 303 → /admin, the cookie carries every flag (Secure included by
/// default), the session row exists, and the durable `login-succeeded` row landed.
#[tokio::test(flavor = "multi_thread")]
async fn login_success_mints_session_cookie_and_emits() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-ok");
    create_user(&pool, &user, "right").await;

    let resp = post_login(&st, "203.0.113.10:9999", &user, "right").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(location_of(&resp), "/admin");
    let sc = set_cookie(&resp);
    for flag in ["HttpOnly", "SameSite=Strict", "Path=/admin", "Max-Age=43200", "Secure"] {
        assert!(sc.contains(flag), "Set-Cookie missing {flag}: {sc}");
    }
    let token = token_of(&sc);
    assert_eq!(token.len(), 43, "32B base64url token");

    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM admin.sessions WHERE token = $1 AND username = $2 AND expires_at > now()",
    )
    .bind(&token)
    .bind(&user)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(n, 1, "session row minted");
    assert_eq!(action_rows(&pool, "actor", &user, "login-succeeded").await, 1);

    cleanup_user(&pool, &user).await;
    cleanup_ip(&pool, "203.0.113.10").await;
}

/// `ADMIN_COOKIE_SECURE=0` variant: everything identical except no `Secure` flag.
#[tokio::test(flavor = "multi_thread")]
async fn login_cookie_without_secure_when_opted_out() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, false).await;
    let user = uniq("t-insec");
    create_user(&pool, &user, "right").await;

    let resp = post_login(&st, "203.0.113.11:9999", &user, "right").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let sc = set_cookie(&resp);
    assert!(!sc.contains("Secure"), "Secure must be absent when opted out: {sc}");
    for flag in ["HttpOnly", "SameSite=Strict", "Path=/admin", "Max-Age=43200"] {
        assert!(sc.contains(flag), "Set-Cookie missing {flag}: {sc}");
    }

    cleanup_user(&pool, &user).await;
    cleanup_ip(&pool, "203.0.113.11").await;
}

/// No username oracle: wrong password, unknown user, and a LOCKED user answer 401
/// with BYTE-IDENTICAL bodies.
#[tokio::test(flavor = "multi_thread")]
async fn failed_logins_have_identical_generic_401_bodies() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-oracle");
    create_user(&pool, &user, "right").await;
    // A pre-locked user (row planted directly).
    let locked_user = uniq("t-locked");
    create_user(&pool, &locked_user, "right").await;
    sqlx::query(
        "INSERT INTO admin.login_attempts (subject, fails, locked_until)
         VALUES ($1, 5, now() + interval '10 minutes')",
    )
    .bind(format!("user:{locked_user}"))
    .execute(&pool)
    .await
    .unwrap();

    let wrong = post_login(&st, "203.0.113.12:9999", &user, "nope").await;
    let unknown = post_login(&st, "203.0.113.12:9999", &uniq("t-ghost"), "nope").await;
    let locked = post_login(&st, "203.0.113.12:9999", &locked_user, "right").await;

    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(locked.status(), StatusCode::UNAUTHORIZED);
    let (a, b, c) = (
        body_string(wrong).await,
        body_string(unknown).await,
        body_string(locked).await,
    );
    assert_eq!(a, b, "wrong-pass and unknown-user bodies must be identical");
    assert_eq!(a, c, "locked body must be identical too (no lock oracle)");
    assert!(a.contains(GENERIC_LOGIN_ERROR));

    cleanup_user(&pool, &user).await;
    cleanup_user(&pool, &locked_user).await;
    cleanup_ip(&pool, "203.0.113.12").await;
}

/// The user row locks at 5 consecutive fails (emitting `login-locked`), the correct
/// password STILL answers the generic 401 while locked (and does not increment),
/// and after the lock window expires the correct password logs in and resets the
/// attempt rows.
#[tokio::test(flavor = "multi_thread")]
async fn user_locks_at_five_and_unlocks_after_window() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-lock5");
    let subject = format!("user:{user}");
    create_user(&pool, &user, "right").await;

    for i in 0..5 {
        let resp = post_login(&st, "203.0.113.13:9999", &user, "wrong").await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "fail #{i}");
    }
    assert_eq!(attempts_row(&pool, &subject).await, Some((5, true)), "locked at 5");
    assert_eq!(action_rows(&pool, "actor", &user, "login-locked").await, 1);

    // Correct password while locked: same generic 401, no further increment.
    let resp = post_login(&st, "203.0.113.13:9999", &user, "right").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(attempts_row(&pool, &subject).await, Some((5, true)), "no increment while locked");

    // Expire the lock window → the correct password succeeds and resets the rows.
    sqlx::query(
        "UPDATE admin.login_attempts SET locked_until = now() - interval '1 second' WHERE subject = $1",
    )
    .bind(&subject)
    .execute(&pool)
    .await
    .unwrap();
    let resp = post_login(&st, "203.0.113.13:9999", &user, "right").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "unlocked after the window");
    assert_eq!(attempts_row(&pool, &subject).await, None, "attempt rows reset on success");

    cleanup_user(&pool, &user).await;
    cleanup_ip(&pool, "203.0.113.13").await;
}

/// The IP row accumulates across usernames but does NOT lock below its 20
/// threshold — a shared office IP isn't bricked by one folk's typos [R2].
#[tokio::test(flavor = "multi_thread")]
async fn ip_row_accumulates_but_does_not_lock_below_twenty() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let ip = "203.0.113.14";
    let peer = format!("{ip}:9999");
    let ghosts: Vec<String> = (0..3).map(|_| uniq("t-ipghost")).collect();

    for g in &ghosts {
        let resp = post_login(&st, &peer, g, "wrong").await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    assert_eq!(
        attempts_row(&pool, &format!("ip:{ip}")).await,
        Some((3, false)),
        "ip row counts but is not locked below 20"
    );

    // The same IP can still log a real user in.
    let user = uniq("t-ipok");
    create_user(&pool, &user, "right").await;
    let resp = post_login(&st, &peer, &user, "right").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    cleanup_user(&pool, &user).await;
    for g in &ghosts {
        cleanup_user(&pool, g).await;
    }
    cleanup_ip(&pool, ip).await;
}

/// An expired session is a miss: page GETs bounce to the login form, POSTs 401.
/// The login page serves 200 with the form (the split-proof `[AD1]` shape).
#[tokio::test(flavor = "multi_thread")]
async fn login_page_serves_the_form_with_security_headers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;

    let login = send(&st, form_req("GET", "/admin/login", "203.0.113.16:9999", None, None)).await;
    assert_eq!(login.status(), StatusCode::OK);
    let html = body_string(login).await;
    assert!(html.contains(r#"action="/admin/login""#));
    // Security headers ride the admin router.
    // (Checked on a fresh response since `html` consumed the first.)
    let login2 = send(&st, form_req("GET", "/admin/login", "203.0.113.16:9999", None, None)).await;
    assert!(login2.headers().contains_key(header::CONTENT_SECURITY_POLICY));
    assert_eq!(login2.headers()[header::X_FRAME_OPTIONS], "DENY");
    assert_eq!(login2.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(login2.headers()[header::REFERRER_POLICY], "no-referrer");
}

/// Logout: CSRF-gated, deletes the session row, clears the cookie, emits the
/// durable `logout`.
#[tokio::test(flavor = "multi_thread")]
async fn logout_deletes_session_clears_cookie_and_emits() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-logout");
    create_user(&pool, &user, "right").await;

    let resp = post_login(&st, "203.0.113.19:9999", &user, "right").await;
    let token = token_of(&set_cookie(&resp));
    let cookie = format!("admin_session={token}");
    let csrf = csrf_of(&pool, &token).await;

    // Without _csrf → 403, session intact.
    let bad = send(
        &st,
        form_req("POST", "/admin/logout", "203.0.113.19:9999", Some(&cookie), Some(String::new())),
    )
    .await;
    assert_eq!(bad.status(), StatusCode::FORBIDDEN);

    let good = send(
        &st,
        form_req(
            "POST",
            "/admin/logout",
            "203.0.113.19:9999",
            Some(&cookie),
            Some(format!("_csrf={csrf}")),
        ),
    )
    .await;
    assert_eq!(good.status(), StatusCode::SEE_OTHER);
    assert_eq!(location_of(&good), "/admin/login");
    let sc = set_cookie(&good);
    assert!(sc.contains("Max-Age=0"), "clearing cookie: {sc}");

    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM admin.sessions WHERE token = $1")
        .bind(&token)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "session row deleted");
    assert_eq!(action_rows(&pool, "actor", &user, "logout").await, 1);

    cleanup_user(&pool, &user).await;
    cleanup_ip(&pool, "203.0.113.19").await;
}

/// Zero admin users is a WARNED boot, never a failure: the full lifecycle prefix
/// (`register` → `migrate` → `start`) succeeds against a live DB regardless of the
/// user count — the old `ADMIN_USER` fail-closed env gate is gone.
#[tokio::test(flavor = "multi_thread")]
async fn zero_user_boot_is_allowed() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;

    let ctx = Context::with_db(pool.clone());
    let admin = Admin::new();
    admin.register(&ctx).unwrap();
    {
        // `init` reads process env synchronously; participate in the env-test lock so
        // this lifecycle test cannot observe another test's temporary dev knob.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        admin.init(&ctx).unwrap();
    }
    assert!(!login_reaper_is_owned(&admin), "init must wire without spawning background work");
    admin.migrate(&ctx).await.unwrap();
    admin.start(&ctx).await.expect("start must succeed with zero users (warn only)");
    assert!(login_reaper_is_owned(&admin), "a successful start must own the limiter reaper");
    admin.stop(&ctx).await.unwrap();
    assert!(!login_reaper_is_owned(&admin), "stop must await and release the limiter reaper");
}

#[tokio::test(flavor = "multi_thread")]
async fn migrate_is_idempotent_including_attempt_retention_index() {
    let Some(pool) = test_pool().await else { return };
    let ctx = Context::with_db(pool);
    let admin = Admin::new();
    admin.register(&ctx).unwrap();
    admin.migrate(&ctx).await.unwrap();
    admin.migrate(&ctx).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_and_invalid_usernames_never_create_user_attempt_rows() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let ghost = uniq("t-no-ghost-row");
    let ip = "203.0.113.81";

    let unknown = post_login(&st, &format!("{ip}:9999"), &ghost, "wrong").await;
    assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);
    let invalid_name = "x".repeat(129);
    let invalid = post_login(&st, &format!("{ip}:9999"), &invalid_name, "wrong").await;
    assert_eq!(invalid.status(), StatusCode::UNAUTHORIZED);

    assert_eq!(attempts_row(&pool, &format!("user:{ghost}")).await, None);
    assert_eq!(attempts_row(&pool, &format!("user:{invalid_name}")).await, None);
    assert_eq!(attempts_row(&pool, &format!("ip:{ip}")).await, Some((2, false)));
    cleanup_ip(&pool, ip).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn login_ip_limiter_returns_exact_retry_after() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let st = Arc::new(AdminState {
        env: render::env().unwrap(),
        pool,
        bus: ctx.bus().clone(),
        open: false,
        cookie_secure: true,
        deployment: None,
        trusted: Vec::new(),
        login_slots: Arc::new(tokio::sync::Semaphore::new(32)),
        argon_permits: Arc::new(tokio::sync::Semaphore::new(2)),
        login_limiter: httpmw::IpLimiter::new("admin_login", 0.0, 1),
        login_attempt_gc_requests: AtomicU64::new(0),
        verifier: Arc::new(ArgonVerifier),
    });
    let peer = "203.0.113.82:9999";
    assert_eq!(post_login(&st, peer, "ghost", "wrong").await.status(), StatusCode::UNAUTHORIZED);
    let denied = post_login(&st, peer, "ghost", "wrong").await;
    assert_eq!(denied.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(denied.headers()[header::RETRY_AFTER], "1");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_failures_stop_exactly_at_user_threshold_and_emit_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-parallel-lock");
    let ip = "203.0.113.83";
    create_user(&pool, &user, "right").await;

    let calls = (0..12).map(|i| {
        let st = st.clone();
        let user = user.clone();
        async move {
            post_login(&st, &format!("{ip}:{}", 9000 + i), &user, "wrong").await.status()
        }
    });
    let statuses = futures::future::join_all(calls).await;
    assert!(statuses.iter().all(|status| *status == StatusCode::UNAUTHORIZED));
    assert_eq!(
        attempts_row(&pool, &format!("user:{user}")).await,
        Some((USER_LOCK_THRESHOLD, true))
    );
    assert_eq!(action_rows(&pool, "actor", &user, "login-locked").await, 1);

    cleanup_user(&pool, &user).await;
    cleanup_ip(&pool, ip).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn verifier_runs_exactly_once_for_every_denial_shape() {
    let Some(pool) = test_pool().await else { return };
    let verifier = Arc::new(RecordingVerifier::default());
    let (_ctx, st) = wired_with_verifier(&pool, false, true, verifier.clone()).await;
    let known = uniq("t-verify-known");
    let user_locked = uniq("t-verify-userlocked");
    let ip_locked_user = uniq("t-verify-iplocked");
    create_user(&pool, &known, "right").await;
    create_user(&pool, &user_locked, "right").await;
    create_user(&pool, &ip_locked_user, "right").await;
    sqlx::query("INSERT INTO admin.login_attempts(subject,fails,locked_until) VALUES ($1,5,now()+interval '10 minutes')")
        .bind(format!("user:{user_locked}"))
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO admin.login_attempts(subject,fails,locked_until) VALUES ($1,20,now()+interval '10 minutes')")
        .bind("ip:203.0.113.94")
        .execute(&pool).await.unwrap();

    let invalid_username = "x".repeat(129);
    let cases = [
        ("203.0.113.90:1", known.as_str(), "known-secret"),
        ("203.0.113.91:1", "unknown-structural", "unknown-secret"),
        ("203.0.113.92:1", user_locked.as_str(), "locked-secret"),
        ("203.0.113.94:1", ip_locked_user.as_str(), "ip-locked-secret"),
        ("203.0.113.95:1", invalid_username.as_str(), "invalid-secret"),
    ];
    for (peer, user, pass) in cases {
        assert_eq!(post_login(&st, peer, user, pass).await.status(), StatusCode::UNAUTHORIZED);
    }
    {
        let calls = verifier.calls.lock().unwrap();
        assert_eq!(calls.len(), 5, "one verifier call per admitted request");
        assert_eq!(calls[0].1, "known-secret");
        for (_, candidate) in &calls[1..] {
            assert_eq!(candidate, "admin-invalid-credentials");
        }
    }

    for user in [&known, &user_locked, &ip_locked_user] { cleanup_user(&pool, user).await; }
    for ip in ["203.0.113.90", "203.0.113.91", "203.0.113.92", "203.0.113.94", "203.0.113.95"] {
        cleanup_ip(&pool, ip).await;
    }
}

struct SlowVerifier;
impl PasswordVerifier for SlowVerifier {
    fn verify(&self, _encoded: &str, _password: &str) -> bool {
        std::thread::sleep(Duration::from_millis(150));
        false
    }
}

#[tokio::test(flavor = "current_thread")]
async fn blocking_password_verify_does_not_stall_runtime_heartbeat() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired_with_verifier(&pool, false, true, Arc::new(SlowVerifier)).await;
    let login = post_login(&st, "203.0.113.96:1", "unknown-heartbeat", "wrong");
    let heartbeat = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        1
    };
    let (response, beat) = tokio::join!(login, heartbeat);
    assert_eq!(beat, 1);
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    cleanup_ip(&pool, "203.0.113.96").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crossed_user_and_ip_lock_orders_do_not_deadlock() {
    let Some(pool) = test_pool().await else { return };
    let verifier = Arc::new(RecordingVerifier::default());
    let (_ctx, st) = wired_with_verifier(&pool, false, true, verifier).await;
    let shared_user = uniq("t-two-ip");
    let user_a = uniq("t-one-ip-a");
    let user_b = uniq("t-one-ip-b");
    for user in [&shared_user, &user_a, &user_b] { create_user(&pool, user, "right").await; }

    let calls = vec![
        post_login(&st, "203.0.113.101:1", &shared_user, "wrong"),
        post_login(&st, "203.0.113.102:1", &shared_user, "wrong"),
        post_login(&st, "203.0.113.103:1", &user_a, "wrong"),
        post_login(&st, "203.0.113.103:2", &user_b, "wrong"),
    ];
    let responses = tokio::time::timeout(Duration::from_secs(3), futures::future::join_all(calls))
        .await.expect("sorted advisory locks must not deadlock");
    assert!(responses.iter().all(|r| r.status() == StatusCode::UNAUTHORIZED));

    for user in [&shared_user, &user_a, &user_b] { cleanup_user(&pool, user).await; }
    for ip in ["203.0.113.101", "203.0.113.102", "203.0.113.103"] { cleanup_ip(&pool, ip).await; }
}

#[tokio::test(flavor = "multi_thread")]
async fn login_attempt_gc_removes_only_stale_unlocked_rows() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let stale = format!("ip:198.51.100.{}", UNIQ.fetch_add(1, Ordering::Relaxed) % 200 + 1);
    let locked = format!("user:{}", uniq("t-gc-locked"));
    let fresh = format!("user:{}", uniq("t-gc-fresh"));
    sqlx::query("INSERT INTO admin.login_attempts(subject,fails,updated_at) VALUES ($1,1,now()-interval '25 hours'),($2,5,now()-interval '25 hours'),($3,1,now())")
        .bind(&stale).bind(&locked).bind(&fresh).execute(&pool).await.unwrap();
    sqlx::query("UPDATE admin.login_attempts SET locked_until=now()+interval '1 hour' WHERE subject=$1")
        .bind(&locked).execute(&pool).await.unwrap();
    st.cleanup_login_attempts().await;
    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM admin.login_attempts WHERE subject=ANY($1)")
        .bind([&locked, &fresh]).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 2);
    assert_eq!(attempts_row(&pool, &stale).await, None);
    sqlx::query("DELETE FROM admin.login_attempts WHERE subject=ANY($1)")
        .bind([stale, locked, fresh]).execute(&pool).await.unwrap();
}

/// A verifier that reports when `verify` has started and then blocks until the test
/// releases it — lets the test freeze a login mid-Argon2 deterministically.
struct GatedVerifier {
    started: std::sync::mpsc::Sender<()>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl PasswordVerifier for GatedVerifier {
    fn verify(&self, _encoded: &str, _password: &str) -> bool {
        self.started.send(()).expect("test alive");
        let _ = self.release.lock().unwrap().recv();
        false
    }
}

/// The RAM-cap regression: `spawn_blocking` is NOT cancelled when its JoinHandle
/// drops, so if the argon permit lived in the handler's async frame a client
/// disconnect would release it while the detached 64 MiB hash keeps running. The
/// permit must be owned by the blocking closure — released only AFTER the hash
/// completes, even when the caller future is dropped mid-verify.
#[tokio::test(flavor = "multi_thread")]
async fn argon_permit_survives_login_cancellation_until_hash_completes() {
    let Some(pool) = test_pool().await else { return };
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let verifier = Arc::new(GatedVerifier {
        started: started_tx,
        release: Mutex::new(release_rx),
    });
    let (_ctx, st) = wired_with_verifier(&pool, false, true, verifier).await;
    assert_eq!(st.argon_permits.available_permits(), 2);

    let task_st = st.clone();
    let login = tokio::spawn(async move {
        post_login(&task_st, "203.0.113.97:1", "unknown-cancelled", "wrong").await
    });
    // Wait until the login is provably inside the blocking verify.
    tokio::task::spawn_blocking(move || started_rx.recv().expect("verify started"))
        .await
        .unwrap();
    assert_eq!(st.argon_permits.available_permits(), 1);

    // Simulate the client disconnect: abort drops the handler future at its
    // `.await` on the spawn_blocking JoinHandle; the blocking hash keeps running.
    login.abort();
    let err = login.await.expect_err("login task was aborted mid-verify");
    assert!(err.is_cancelled());
    assert_eq!(
        st.argon_permits.available_permits(),
        1,
        "cancelling the request must NOT release the argon permit while the hash still runs"
    );

    // Let the hash finish; only then may the permit return.
    release_tx.send(()).expect("verifier still blocked");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while st.argon_permits.available_permits() != 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "permit was not released after the blocking verify completed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    cleanup_ip(&pool, "203.0.113.97").await;
}

// ============================================================================
// Control-plane panels: the list-column fan-out through `GET /admin/_panel/..`,
// the write affordance and a ColumnCells answer in `panels::resolve`. Every
// module is its own source, routed by the production manifest refresh.
// ============================================================================

use std::collections::BTreeMap;

use controlplane::{
    ActionDecl, ActionPoint, Align, Cell, CellKind, ContributionDecl, DataTable, Emphasis, EntityKindDecl, EntityRef,
    InvokeCall, InvokeOutcome, KpiTile, Manifest, PageInfo, Palette, PanelBody, PanelQuery, Point, Primitive,
    Link, PropertyList, Role, Row, SearchDecl, SearchHit, SearchQuery, Source, Then,
};

use crate::engine::columns::{self, ColumnOutcome};
use crate::engine::labels;
use crate::engine::manifests::{refresh_once, Snapshot};
use crate::engine::panels::{self, PanelState};
use crate::engine::roles::Operator;
use crate::engine::Engine;
use crate::golden_tests::table_grid;

#[derive(Clone)]
enum Answer {
    Body(Box<Primitive>),
    Fail(opsapi::Error),
}

fn answer(primitive: Primitive) -> Answer {
    Answer::Body(Box::new(primitive))
}

/// A provider that records every `PanelQuery` it is asked and answers by contribution id; it
/// answers every search with its set hits, counts and records invokes and refuses each.
struct Recording {
    manifest: Manifest,
    answers: Mutex<BTreeMap<String, Answer>>,
    calls: Mutex<Vec<PanelQuery>>,
    hits: Mutex<Vec<SearchHit>>,
    invokes: AtomicU32,
    invoked: Mutex<Vec<InvokeCall>>,
}

impl Recording {
    fn new(manifest: Manifest, answers: &[(&str, Answer)]) -> Arc<Recording> {
        let answers = answers.iter().map(|(id, a)| (id.to_string(), a.clone())).collect();
        let (answers, calls, invokes) = (Mutex::new(answers), Mutex::new(Vec::new()), AtomicU32::new(0));
        let (hits, invoked) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
        Arc::new(Recording { manifest, answers, calls, hits, invokes, invoked })
    }

    fn hits(&self, hits: Vec<SearchHit>) {
        *self.hits.lock().unwrap() = hits;
    }

    fn answer(&self, contribution: &str, answer: Answer) {
        self.answers.lock().unwrap().insert(contribution.to_string(), answer);
    }

    fn calls(&self) -> Vec<PanelQuery> {
        self.calls.lock().unwrap().clone()
    }

    /// The action of every invoke, in order.
    fn invoked_actions(&self) -> Vec<String> {
        self.invoked.lock().unwrap().iter().map(|call| call.action.clone()).collect()
    }
}

#[async_trait::async_trait]
impl controlplane::Provider for Recording {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.calls.lock().unwrap().push(req.clone());
        match self.answers.lock().unwrap().get(&req.contribution).cloned() {
            Some(Answer::Body(primitive)) => Ok(PanelBody::new(*primitive)),
            Some(Answer::Fail(error)) => Err(error),
            None => Err(opsapi::Error::internal(format!("no answer for {}", req.contribution))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(self.hits.lock().unwrap().clone())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.invokes.fetch_add(1, Ordering::SeqCst);
        self.invoked.lock().unwrap().push(req);
        Err(opsapi::Error::forbidden("a recording provider writes nothing"))
    }
}

fn contribution(id: &str, point: Point, min_role: Role) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point,
        order: 0,
        title: id.to_string(),
        icon: String::new(),
        min_role,
        cache_ttl_s: None,
        deadline_ms: 0,
        readonly: None,
    }
}

fn list_column(id: &str, kind: &str, label: &str, min_role: Role, order: i32) -> ContributionDecl {
    let point = Point::EntityListColumn { kind: kind.to_string(), label: label.to_string(), align: Align::Left };
    ContributionDecl { order, ..contribution(id, point, min_role) }
}

fn module(name: &str, contributions: Vec<ContributionDecl>, actions: Vec<ActionDecl>, writes: bool) -> Manifest {
    Manifest { module: name.to_string(), contributions, actions, writes, ..Manifest::default() }
}

fn action_decl(id: &str, point: ActionPoint, implemented: bool) -> ActionDecl {
    ActionDecl {
        id: id.to_string(),
        point,
        label: id.to_string(),
        icon: String::new(),
        order: 0,
        danger: false,
        multi: false,
        min_role: Role::Viewer,
        then: Then::Invoke,
        implemented,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: false,
    }
}

fn text(value: &str) -> Cell {
    Cell { kind: CellKind::Text, value: value.to_string(), tone: None, link: None, bar: None, more: Vec::new(), row: false, label: None }
}

fn table_row(entity: Option<(&str, &str)>, name: &str) -> Row {
    Row {
        entity: entity.map(|(kind, id)| EntityRef { kind: kind.to_string(), id: id.to_string() }),
        cells: vec![text(name), text("active")],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

/// A two-column table whose `player` list columns go after its first column.
fn players_table(rows: Vec<Row>) -> Primitive {
    let column = |key: &str, label: &str| controlplane::Column {
        key: key.to_string(),
        label: label.to_string(),
        kind: CellKind::Text,
        sortable: false,
        align: Align::Left,
        sorted: None,
        wrap: false,
    };
    Primitive::DataTable(DataTable {
        columns: vec![column("name", "Name"), column("status", "Status")],
        rows,
        page: PageInfo { next_cursor: None, size: 25, total: None },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: Some("player".to_string()),
        list_columns_at: 1,
        item_noun: None,
    })
}

/// Two players, a guild and a row with no entity, in that order around the guild.
fn mixed_rows() -> Vec<Row> {
    vec![
        table_row(Some(("player", "p-1")), "Anna"),
        table_row(Some(("guild", "g-7")), "Night Owls"),
        table_row(None, "system"),
        table_row(Some(("player", "p-2")), "Bjorn"),
    ]
}

/// Each module behind its own source: `players` serves the table page, `levels` (Level),
/// `guilds` (Guild) and `secrets` (Secret, admin only) are `player` list columns, and
/// `members` (Members) is a `guild` list column. Level answers `p-1`, and `g-7` too, which
/// no `player` row may draw.
struct Fleet {
    engine: Arc<Engine>,
    players: Arc<Recording>,
    levels: Arc<Recording>,
    guilds: Arc<Recording>,
    secrets: Arc<Recording>,
    members: Arc<Recording>,
}

impl Fleet {
    async fn new(table: Primitive, guild: Answer, players_write: bool, players_actions: Vec<ActionDecl>) -> Fleet {
        let page = contribution("list", Point::Page("players".to_string()), Role::Viewer);
        Fleet::serving(page, table, guild, players_write, players_actions).await
    }

    /// The fleet with `page` as the players page's declaration.
    async fn serving(
        page: ContributionDecl,
        table: Primitive,
        guild: Answer,
        players_write: bool,
        players_actions: Vec<ActionDecl>,
    ) -> Fleet {
        let players = Recording::new(
            module("players", vec![page], players_actions, players_write),
            &[("list", answer(table))],
        );
        let levels_cells = BTreeMap::from([("p-1".to_string(), text("12")), ("g-7".to_string(), text("99"))]);
        let levels = Recording::new(
            module("levels", vec![list_column("level", "player", "Level", Role::Viewer, 0)], Vec::new(), false),
            &[("level", answer(Primitive::ColumnCells(levels_cells)))],
        );
        let guilds = Recording::new(
            module("guilds", vec![list_column("guild", "player", "Guild", Role::Viewer, 1)], Vec::new(), false),
            &[("guild", guild)],
        );
        let secrets = Recording::new(
            module("secrets", vec![list_column("secret", "player", "Secret", Role::Admin, 2)], Vec::new(), false),
            &[("secret", answer(Primitive::ColumnCells(BTreeMap::new())))],
        );
        let members = Recording::new(
            module("members", vec![list_column("members", "guild", "Members", Role::Viewer, 3)], Vec::new(), false),
            &[("members", answer(Primitive::ColumnCells(BTreeMap::new())))],
        );
        let providers: Vec<Arc<dyn controlplane::Provider>> =
            vec![players.clone(), levels.clone(), guilds.clone(), secrets.clone(), members.clone()];
        let engine = Arc::new(sourced(providers).await);
        assert_eq!(engine.snapshot().modules.len(), 5, "every source's manifest is routed");
        Fleet { engine, players, levels, guilds, secrets, members }
    }

    async fn get(&self, st: &Arc<AdminState>, cookie: &str, uri: &str) -> (StatusCode, String) {
        portal_get(&self.engine, st, cookie, uri).await
    }
}

/// An engine routing each provider through a source of its own, as split peers are.
async fn sourced(providers: Vec<Arc<dyn controlplane::Provider>>) -> Engine {
    let sources = providers
        .into_iter()
        .map(|provider| Source {
            peer: format!("{}-svc", provider.manifest().module),
            face: Arc::new(controlplane::LocalFace::new(vec![provider])),
        })
        .collect();
    let engine = Engine::new();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    engine
}

async fn portal_get(engine: &Arc<Engine>, st: &Arc<AdminState>, cookie: &str, uri: &str) -> (StatusCode, String) {
    let portal = crate::routes::Portal { st: st.clone(), engine: engine.clone() };
    let req = Request::builder().uri(uri).header("cookie", cookie).body(Body::empty()).unwrap();
    let resp = crate::routes::router(portal).oneshot(req).await.unwrap();
    let status = resp.status();
    (status, body_string(resp).await)
}

/// An `operator` session cookie for a fresh user, who is below `secrets`' admin column.
async fn operator_cookie(pool: &PgPool, user: &str) -> String {
    sqlx::query("INSERT INTO admin.users (username, pass_hash, role) VALUES ($1, 'unused', 'operator')")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    let token = uniq("tok");
    sqlx::query(
        "INSERT INTO admin.sessions (token, username, csrf_token, expires_at)
         VALUES ($1, $2, 'csrf', now() + interval '1 hour')",
    )
    .bind(&token)
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
    format!("{SESSION_COOKIE}={token}")
}

const PLAYERS_PANEL: &str = "/admin/_panel/players/list";
const GUILD_MARKER: &str = r#"<span class="muted" title="guilds module unavailable">"#;

/// The page as an operator sees it with Guild failing as `guild`: one call per allowed
/// `player` column with the page's player ids in row order, none for the admin-only or the
/// `guild` column, Level's cell at `list_columns_at` for the row it answered and empty
/// elsewhere, and Guild's marker in every row with exactly one warn banner.
async fn assert_one_fan_out_with_guild_failing(guild: Answer, why: &str) {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols");
    let cookie = operator_cookie(&pool, &user).await;
    let fleet = Fleet::new(players_table(mixed_rows()), guild, true, Vec::new()).await;

    let (status, raw) = fleet.get(&st, &cookie, PLAYERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{why}: {raw}");
    assert!(raw.contains(r#"data-state="ok""#), "{why}: {raw}");
    let refs = vec!["p-1".to_string(), "p-2".to_string()];
    for (name, column) in [("levels", &fleet.levels), ("guilds", &fleet.guilds)] {
        let calls = column.calls();
        assert_eq!(calls.len(), 1, "{why}: {name} is called once per page: {calls:?}");
        assert_eq!(calls[0].refs, refs, "{why}: {name} gets the player ids in row order");
        assert_eq!(calls[0].entity, None, "{why}: {name}");
    }
    assert!(fleet.secrets.calls().is_empty(), "{why}: a column above the operator's role is never called");
    assert!(fleet.members.calls().is_empty(), "{why}: a column of another kind is never called");
    assert_eq!(fleet.players.calls().len(), 1, "{why}");
    assert!(fleet.players.calls()[0].refs.is_empty(), "{why}: a page panel's own query carries no refs");

    let (heads, rows) = table_grid(&raw);
    assert_eq!(heads, ["Name", "<span>Level</span>", "<span>Guild</span>", "Status"], "{why}");
    assert_eq!(rows.len(), 4, "{why}");
    assert_eq!(rows[0][1], "12", "{why}: the answered row's cell");
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            assert_eq!(row[1], "", "{why}: row {i} has no Level cell: {row:?}");
        }
        assert!(row[2].starts_with(GUILD_MARKER), "{why}: row {i} draws Guild's marker: {row:?}");
    }
    assert_eq!(raw.matches(r#"<div class="banner warn">"#).count(), 1, "{why}: {raw}");
    assert!(raw.contains("Guild column unavailable — guilds module did not answer."), "{why}: {raw}");
    assert!(!raw.contains("Secret") && !raw.contains("Members"), "{why}: {raw}");

    cleanup_user(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn list_columns_fan_out_once_per_page_and_a_failing_column_marks_every_row() {
    assert_one_fan_out_with_guild_failing(
        Answer::Fail(opsapi::Error::unavailable("guild store down")),
        "a column answering an error",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_column_answering_another_primitive_fails_like_an_error() {
    let cell = answer(Primitive::Cell(text("Night Owls")));
    assert_one_fan_out_with_guild_failing(cell, "a column answering a Cell").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_column_answering_not_found_fails_like_an_error() {
    let missing = Answer::Fail(opsapi::Error::not_found("no guild for these players"));
    assert_one_fan_out_with_guild_failing(missing, "a column answering NotFound").await;
}

/// Only an ok or readonly table fans out: the same page gone stale on its cached copy draws
/// its rows without a list column and calls none.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_table_draws_no_list_columns_and_calls_none() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols-stale");
    let cookie = operator_cookie(&pool, &user).await;
    let page = ContributionDecl {
        cache_ttl_s: Some(3600),
        ..contribution("list", Point::Page("players".to_string()), Role::Viewer)
    };
    let guild_ok = answer(Primitive::ColumnCells(BTreeMap::new()));
    let fleet = Fleet::serving(page, players_table(mixed_rows()), guild_ok, true, Vec::new()).await;

    let (_, raw) = fleet.get(&st, &cookie, PLAYERS_PANEL).await;
    assert!(raw.contains(r#"data-state="ok""#), "{raw}");
    assert_eq!(table_grid(&raw).0, ["Name", "<span>Level</span>", "<span>Guild</span>", "Status"]);
    assert_eq!((fleet.levels.calls().len(), fleet.guilds.calls().len()), (1, 1));

    fleet.players.answer("list", Answer::Fail(opsapi::Error::unavailable("player store down")));
    let (status, raw) = fleet.get(&st, &cookie, PLAYERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"data-state="stale""#), "{raw}");
    assert_eq!(fleet.players.calls().len(), 2);
    let calls = (fleet.levels.calls().len(), fleet.guilds.calls().len());
    assert_eq!(calls, (1, 1), "a stale table calls no list column");
    let (heads, rows) = table_grid(&raw);
    assert_eq!(heads, ["Name", "Status"], "a stale table draws no list column");
    assert_eq!(rows.len(), 4, "the cached rows are drawn");

    cleanup_user(&pool, &user).await;
}

/// A readonly table page fans out too; an empty table and a table with no row of the
/// columns' kind make no column call.
#[tokio::test(flavor = "multi_thread")]
async fn list_columns_fan_out_on_a_readonly_page_and_not_without_refs() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols-ro");
    let cookie = operator_cookie(&pool, &user).await;
    let guild_ok = || answer(Primitive::ColumnCells(BTreeMap::new()));

    let ban = action_decl("ban", ActionPoint::TableRow("list".to_string()), true);
    let readonly = Fleet::new(players_table(mixed_rows()), guild_ok(), false, vec![ban]).await;
    let (_, raw) = readonly.get(&st, &cookie, PLAYERS_PANEL).await;
    assert!(raw.contains(r#"data-state="readonly""#), "{raw}");
    assert_eq!(readonly.levels.calls().len(), 1, "a readonly table still draws its list columns");
    assert_eq!(readonly.guilds.calls().len(), 1);
    assert_eq!(table_grid(&raw).0, ["Name", "<span>Level</span>", "<span>Guild</span>", "Status"]);

    let empty = Fleet::new(players_table(Vec::new()), guild_ok(), true, Vec::new()).await;
    let (_, raw) = empty.get(&st, &cookie, PLAYERS_PANEL).await;
    assert!(raw.contains(r#"data-state="empty""#), "{raw}");
    assert!(empty.levels.calls().is_empty() && empty.guilds.calls().is_empty(), "an empty table calls no column");

    let no_players = vec![table_row(Some(("guild", "g-7")), "Night Owls"), table_row(None, "system")];
    let unrelated = Fleet::new(players_table(no_players), guild_ok(), true, Vec::new()).await;
    let (_, raw) = unrelated.get(&st, &cookie, PLAYERS_PANEL).await;
    assert!(raw.contains(r#"data-state="ok""#), "{raw}");
    assert!(unrelated.levels.calls().is_empty() && unrelated.guilds.calls().is_empty(), "no player row, no call");
    assert!(unrelated.members.calls().is_empty(), "a guild row does not call the guild column of a player table");

    cleanup_user(&pool, &user).await;
}

/// A declared list column's own panel URL is refused for an operator its role admits,
/// without calling it; an undeclared id is refused too.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_columns_own_panel_url_is_not_found_and_never_called() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols-404");
    let cookie = operator_cookie(&pool, &user).await;
    let guild_ok = answer(Primitive::ColumnCells(BTreeMap::new()));
    let fleet = Fleet::new(players_table(mixed_rows()), guild_ok, true, Vec::new()).await;

    let (status, raw) = fleet.get(&st, &cookie, "/admin/_panel/levels/level").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(raw.contains("is a list column; its table draws it"), "{raw}");
    assert!(fleet.levels.calls().is_empty(), "the refused column is never called");

    let (status, raw) = fleet.get(&st, &cookie, "/admin/_panel/levels/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(fleet.levels.calls().is_empty());

    cleanup_user(&pool, &user).await;
}

/// `PanelQuery`'s JSON form keeps `refs`, in order.
#[test]
fn panel_query_json_keeps_refs() {
    let query = PanelQuery {
        module: "levels".to_string(),
        contribution: "level".to_string(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: vec!["p-2".to_string(), "p-1".to_string()],
    };
    let back: PanelQuery = serde_json::from_str(&serde_json::to_string(&query).unwrap()).unwrap();
    assert_eq!(back, query);
    assert_eq!(back.refs, ["p-2", "p-1"]);
}

/// A provider whose every panel call never answers.
struct Hung {
    manifest: Manifest,
}

#[async_trait::async_trait]
impl controlplane::Provider for Hung {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, _req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        std::future::pending().await
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, _req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        Err(opsapi::Error::forbidden("a hung provider writes nothing"))
    }
}

/// A `player` list column, the only contribution of module `name`, that never answers
/// within its 50 ms deadline.
fn hung_column(name: &str, order: i32) -> Arc<dyn controlplane::Provider> {
    let decl = ContributionDecl { deadline_ms: 50, ..list_column(name, "player", name, Role::Viewer, order) };
    Arc::new(Hung { manifest: module(name, vec![decl], Vec::new(), false) })
}

/// Far past every deadline below, so a fan-out that never returns fails instead of hanging.
const HANG_GUARD: Duration = Duration::from_secs(3600);

/// The `player` fan-out of `p-1` and `p-2` for an admin, and the virtual time it took.
async fn fan_out_guarded(engine: &Engine) -> (Vec<columns::ListColumn>, Duration) {
    fan_out_refs(engine, vec!["p-1".to_string(), "p-2".to_string()]).await
}

/// The `player` fan-out of `refs` for an admin, and the virtual time it took.
async fn fan_out_refs(engine: &Engine, refs: Vec<String>) -> (Vec<columns::ListColumn>, Duration) {
    let operator = Operator { login: "ops".to_string(), role: Role::Admin };
    let snapshot = engine.snapshot();
    let start = tokio::time::Instant::now();
    let fanned = tokio::time::timeout(HANG_GUARD, columns::fan_out(&snapshot, &operator, "player", refs))
        .await
        .expect("the fan-out returns once its deadlines elapse");
    (fanned, start.elapsed())
}

/// A column that never answers fails at its own deadline; the column beside it keeps its
/// cells.
#[tokio::test(start_paused = true)]
async fn a_hung_list_column_fails_at_its_deadline_beside_one_that_answers() {
    let cells = BTreeMap::from([("p-1".to_string(), text("Night Owls"))]);
    let guilds = Recording::new(
        module("guilds", vec![list_column("guild", "player", "Guild", Role::Viewer, 1)], Vec::new(), false),
        &[("guild", answer(Primitive::ColumnCells(cells.clone())))],
    );
    let engine = sourced(vec![hung_column("levels", 0), guilds.clone()]).await;

    let (fanned, elapsed) = fan_out_guarded(&engine).await;
    assert_eq!(fanned.len(), 2);
    assert_eq!(fanned[0].module, "levels");
    match &fanned[0].outcome {
        ColumnOutcome::Failed(why) => assert_eq!(why, "deadline of 50ms elapsed"),
        other => panic!("the hung column must fail: {other:?}"),
    }
    assert_eq!(fanned[1].module, "guilds");
    match &fanned[1].outcome {
        ColumnOutcome::Cells(got) => assert_eq!(got, &cells),
        other => panic!("the answering column keeps its cells: {other:?}"),
    }
    assert_eq!(guilds.calls().len(), 1);
    assert!(elapsed >= Duration::from_millis(50), "{elapsed:?}");
}

/// Two hung columns wait out their deadlines together, not one after the other.
#[tokio::test(start_paused = true)]
async fn hung_list_columns_wait_out_their_deadlines_concurrently() {
    let engine = sourced(vec![hung_column("levels", 0), hung_column("ranks", 1)]).await;

    let (fanned, elapsed) = fan_out_guarded(&engine).await;
    assert_eq!(fanned.len(), 2);
    for column in &fanned {
        let failed = matches!(&column.outcome, ColumnOutcome::Failed(why) if why == "deadline of 50ms elapsed");
        assert!(failed, "{column:?}");
    }
    assert!(elapsed >= Duration::from_millis(50), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(100), "two 50 ms deadlines in sequence take 100 ms: {elapsed:?}");
}

#[derive(Clone, Copy)]
enum ChunkAnswer {
    Cells,
    Fail,
    Wrong,
}

/// A provider whose one `player` list column, under a 100 ms deadline, answers each call
/// after the delay and with the answer planned for the call's first ref (none and a cell per
/// ref by default); it records each call's refs and the instant it started.
struct Chunked {
    manifest: Manifest,
    plan: BTreeMap<String, (Duration, ChunkAnswer)>,
    calls: Mutex<Vec<Vec<String>>>,
    starts: Mutex<Vec<tokio::time::Instant>>,
}

const CHUNKED_DEADLINE: Duration = Duration::from_millis(100);

impl Chunked {
    fn new(plan: &[(&str, Duration, ChunkAnswer)]) -> Arc<Chunked> {
        let decl = ContributionDecl { deadline_ms: 100, ..list_column("level", "player", "Level", Role::Viewer, 0) };
        Chunked::serving(module("levels", vec![decl], Vec::new(), false), plan)
    }

    /// The provider of `manifest`, answering each of its contributions as `new`'s column.
    fn serving(manifest: Manifest, plan: &[(&str, Duration, ChunkAnswer)]) -> Arc<Chunked> {
        let plan = plan.iter().map(|(id, delay, answer)| (id.to_string(), (*delay, *answer))).collect();
        Arc::new(Chunked { manifest, plan, calls: Mutex::new(Vec::new()), starts: Mutex::new(Vec::new()) })
    }

    fn starts(&self) -> Vec<tokio::time::Instant> {
        self.starts.lock().unwrap().clone()
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl controlplane::Provider for Chunked {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.calls.lock().unwrap().push(req.refs.clone());
        self.starts.lock().unwrap().push(tokio::time::Instant::now());
        let first = req.refs.first().cloned().unwrap_or_default();
        let (delay, answer) = self.plan.get(&first).copied().unwrap_or((Duration::ZERO, ChunkAnswer::Cells));
        tokio::time::sleep(delay).await;
        match answer {
            ChunkAnswer::Cells => {
                let cells = req.refs.iter().map(|id| (id.clone(), text(id))).collect();
                Ok(PanelBody::new(Primitive::ColumnCells(cells)))
            }
            ChunkAnswer::Fail => Err(opsapi::Error::unavailable(format!("chunk at {first} failed"))),
            ChunkAnswer::Wrong => Ok(PanelBody::new(Primitive::KpiTiles(Vec::new()))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, _req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        Err(opsapi::Error::forbidden("a chunked provider writes nothing"))
    }
}

/// `count` distinct player ids, `p-0000` upwards.
fn player_ids(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("p-{i:04}")).collect()
}

/// A table's refs of one kind are distinct, in first-row order, and of that kind only.
#[test]
fn list_column_refs_are_distinct_per_kind() {
    let rows = vec![
        table_row(Some(("player", "p-2")), "Ann"),
        table_row(Some(("character", "c-1")), "Mage"),
        table_row(Some(("player", "p-1")), "Bo"),
        table_row(None, "nobody"),
        table_row(Some(("player", "p-2")), "Ann again"),
        table_row(Some(("character", "c-1")), "Mage again"),
    ];
    let Primitive::DataTable(table) = players_table(rows) else { unreachable!() };
    assert_eq!(columns::refs(&table, "player"), ["p-2", "p-1"]);
    assert_eq!(columns::refs(&table, "character"), ["c-1"]);
    assert!(columns::refs(&table, "guild").is_empty());
}

/// More distinct refs than `MAX_PANEL_REFS` go out as chunks of at most the cap, every one
/// of which runs, and together they fill every cell of the column.
#[tokio::test(start_paused = true)]
async fn refs_over_the_cap_split_into_chunks_that_all_fill_the_column() {
    let chunked = Chunked::new(&[]);
    let engine = sourced(vec![chunked.clone()]).await;
    let ids = player_ids(2 * controlplane::MAX_PANEL_REFS + 1);

    let (fanned, _) = fan_out_refs(&engine, ids.clone()).await;
    let calls = chunked.calls();
    let sizes: Vec<usize> = calls.iter().map(Vec::len).collect();
    assert_eq!(sizes, [controlplane::MAX_PANEL_REFS, controlplane::MAX_PANEL_REFS, 1]);
    assert_eq!(calls.concat(), ids);
    assert_eq!(fanned.len(), 1);
    match &fanned[0].outcome {
        ColumnOutcome::Cells(cells) => {
            assert_eq!(cells.len(), ids.len());
            assert!(ids.iter().all(|id| cells.get(id) == Some(&text(id))));
        }
        other => panic!("every chunk answered, so every cell is filled: {other:?}"),
    }
}

/// The chunks of one column all start at the fan-out start and run under the column's one
/// deadline: three chunks each answering at 0.6x of it fill the column before 1.0x has
/// elapsed, which a sequential run (1.8x) or two at a time (1.2x) cannot.
#[tokio::test(start_paused = true)]
async fn the_chunks_of_one_column_run_concurrently_under_its_one_deadline() {
    let ids = player_ids(2 * controlplane::MAX_PANEL_REFS + 1);
    let late = CHUNKED_DEADLINE * 6 / 10;
    let plan: Vec<_> =
        ids.iter().step_by(controlplane::MAX_PANEL_REFS).map(|id| (id.as_str(), late, ChunkAnswer::Cells)).collect();
    assert_eq!(plan.len(), 3);
    let chunked = Chunked::new(&plan);
    let engine = sourced(vec![chunked.clone()]).await;

    let start = tokio::time::Instant::now();
    let (fanned, elapsed) = fan_out_refs(&engine, ids.clone()).await;
    let starts = chunked.starts();
    assert_eq!(starts.len(), 3);
    assert!(starts.iter().all(|s| *s == start), "every chunk starts at the fan-out start: {starts:?} vs {start:?}");
    match &fanned[0].outcome {
        ColumnOutcome::Cells(cells) => assert_eq!(cells.len(), ids.len()),
        other => panic!("every chunk answered within the deadline: {other:?}"),
    }
    assert!(elapsed >= late, "{elapsed:?}");
    assert!(elapsed < CHUNKED_DEADLINE, "chunks not all at once take 1.2x the deadline or more: {elapsed:?}");
}

/// One chunk answering at 1.1x of the column's deadline fails the whole column at the
/// deadline.
#[tokio::test(start_paused = true)]
async fn a_chunk_past_the_column_deadline_fails_the_column() {
    let ids = player_ids(2 * controlplane::MAX_PANEL_REFS);
    let second = ids[controlplane::MAX_PANEL_REFS].as_str();
    let plan = [(second, CHUNKED_DEADLINE * 11 / 10, ChunkAnswer::Cells)];
    let engine = sourced(vec![Chunked::new(&plan)]).await;

    let (fanned, elapsed) = fan_out_refs(&engine, ids).await;
    match &fanned[0].outcome {
        ColumnOutcome::Failed(why) => assert_eq!(why, "deadline of 100ms elapsed"),
        other => panic!("a late chunk fails the column: {other:?}"),
    }
    assert!(elapsed >= CHUNKED_DEADLINE, "{elapsed:?}");
    assert!(elapsed < CHUNKED_DEADLINE * 11 / 10, "the column fails at its deadline: {elapsed:?}");
}

/// A chunk that errors, or answers a primitive other than `ColumnCells`, fails the whole
/// column, though the other chunk filled its cells.
#[tokio::test(start_paused = true)]
async fn one_failing_chunk_fails_the_whole_column() {
    let ids = player_ids(controlplane::MAX_PANEL_REFS + 1);
    let last = ids[controlplane::MAX_PANEL_REFS].as_str();
    let cases = [
        (ChunkAnswer::Fail, format!("chunk at {last} failed")),
        (ChunkAnswer::Wrong, "answered a primitive other than ColumnCells".to_string()),
    ];
    for (answer, expected) in cases {
        let chunked = Chunked::new(&[(last, Duration::ZERO, answer)]);
        let engine = sourced(vec![chunked.clone()]).await;

        let (fanned, _) = fan_out_refs(&engine, ids.clone()).await;
        match &fanned[0].outcome {
            ColumnOutcome::Failed(why) => assert_eq!(why, &expected),
            other => panic!("no partial column: {other:?}"),
        }
        assert_eq!(chunked.calls().len(), 2);
    }
}

/// The monolith face refuses `refs` over `MAX_PANEL_REFS` as invalid before the provider
/// runs, and passes a request at the cap through.
#[tokio::test]
async fn the_local_face_refuses_refs_over_the_cap_before_the_provider_runs() {
    use controlplane::ControlPlane as _;
    let rec = Recording::new(
        module("levels", vec![list_column("level", "player", "Level", Role::Viewer, 0)], Vec::new(), false),
        &[("level", answer(Primitive::ColumnCells(BTreeMap::new())))],
    );
    let provider: Arc<dyn controlplane::Provider> = rec.clone();
    let face = controlplane::LocalFace::new(vec![provider]);
    let query = |count| PanelQuery {
        module: "levels".to_string(),
        contribution: "level".to_string(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: player_ids(count),
    };

    let refused = face.panel(query(controlplane::MAX_PANEL_REFS + 1)).await.expect_err("over the cap");
    assert_eq!(refused.status, opsapi::Status::Invalid);
    assert!(rec.calls().is_empty(), "the provider never ran");

    face.panel(query(controlplane::MAX_PANEL_REFS)).await.expect("at the cap");
    assert_eq!(rec.calls().len(), 1);
}

// ---- labels ------------------------------------------------------------------------

/// A `player` label, `handle`, under a 100 ms deadline.
fn player_label(min_role: Role) -> ContributionDecl {
    let point = Point::EntityLabel { kind: "player".to_string() };
    ContributionDecl { deadline_ms: 100, ..contribution("handle", point, min_role) }
}

/// Module `accounts` declaring the `player` kind, with `label` as its one contribution.
fn label_owner(label: ContributionDecl) -> Manifest {
    player_owner(module("accounts", vec![label], Vec::new(), false))
}

fn player_ref(id: &str) -> EntityRef {
    EntityRef { kind: "player".to_string(), id: id.to_string() }
}

/// The label pass over `body` for `role`, guarded against a hang.
async fn label_pass(engine: &Engine, role: Role, body: &Primitive) -> labels::Labels {
    let operator = Operator { login: "ops".to_string(), role };
    let snapshot = engine.snapshot();
    tokio::time::timeout(HANG_GUARD, labels::pass(&snapshot, &operator, body))
        .await
        .expect("the label pass returns once its deadlines elapse")
}

/// A cell linking player `id` that draws `value`.
fn player_link(id: &str, value: &str) -> Cell {
    Cell { link: Some(controlplane::Link::Entity(player_ref(id))), ..text(value) }
}

/// `mixed_rows` with each entity row's name cell drawing its entity as its raw id.
fn drawn_rows() -> Vec<Row> {
    mixed_rows()
        .into_iter()
        .map(|mut r| {
            if let Some(e) = &r.entity {
                r.cells[0] = Cell { link: Some(controlplane::Link::Entity(e.clone())), ..text(&e.id) };
            }
            r
        })
        .collect()
}

fn labelled(pairs: &[(&str, &str)]) -> labels::Labels {
    pairs.iter().map(|(id, text)| (("player".to_string(), id.to_string()), text.to_string())).collect()
}

/// Only the module declaring the `player` kind is asked for its labels; another module's
/// `EntityLabel` of the kind gets no call, though it sorts first.
#[tokio::test(start_paused = true)]
async fn only_the_kinds_owner_answers_its_labels() {
    let handles = BTreeMap::from([("p-1".to_string(), text("Anna#1")), ("p-2".to_string(), text("Bjorn#2"))]);
    let owner = Recording::new(
        label_owner(player_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(handles)))],
    );
    let rival = Recording::new(
        module("aardvark", vec![ContributionDecl { order: -1, ..player_label(Role::Viewer) }], Vec::new(), false),
        &[("handle", answer(Primitive::ColumnCells(BTreeMap::from([("p-1".to_string(), text("spoofed"))]))))],
    );
    let engine = sourced(vec![rival.clone(), owner.clone()]).await;

    let got = label_pass(&engine, Role::Viewer, &players_table(drawn_rows())).await;
    assert_eq!(got, labelled(&[("p-1", "Anna#1"), ("p-2", "Bjorn#2")]));
    assert!(rival.calls().is_empty(), "a non-owner's label is never called");
    let calls = owner.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].refs, ["p-1", "p-2"]);
    assert_eq!(calls[0].entity, None);
}

/// More distinct refs than `MAX_PANEL_REFS` go out as chunks of at most the cap, and their
/// answers together label every ref.
#[tokio::test(start_paused = true)]
async fn labels_over_the_cap_fill_every_ref() {
    let owner = Chunked::serving(label_owner(player_label(Role::Viewer)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    let ids = player_ids(2 * controlplane::MAX_PANEL_REFS + 1);
    let rows = ids.iter().map(|id| Row { cells: vec![player_link(id, id)], ..table_row(None, id) }).collect();

    let got = label_pass(&engine, Role::Viewer, &players_table(rows)).await;
    let sizes: Vec<usize> = owner.calls().iter().map(Vec::len).collect();
    assert_eq!(sizes, [controlplane::MAX_PANEL_REFS, controlplane::MAX_PANEL_REFS, 1]);
    let pairs: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), id.as_str())).collect();
    assert_eq!(got, labelled(&pairs));
}

/// A timeline entry whose actor links one player and whose target is another labels both in
/// one call; an actor without an entity link and a repeated ref add nothing.
#[tokio::test(start_paused = true)]
async fn an_entry_carrying_an_actor_and_a_target_of_one_kind_labels_both() {
    let owner = Chunked::serving(label_owner(player_label(Role::Viewer)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    let entry = |actor: Option<Cell>, target: &str| controlplane::TimelineEntry {
        at: "2026-11-19T10:00:00Z".to_string(),
        actor,
        title: None,
        verb: "gifted".to_string(),
        target: Some(player_ref(target)),
        summary: String::new(),
        badges: Vec::new(),
        detail: None,
        icon: String::new(),
        tone: None,
    };
    let linked = Cell { link: Some(controlplane::Link::Entity(player_ref("p-1"))), ..text("p-1") };
    let body = Primitive::Timeline(controlplane::Timeline {
        entries: vec![entry(Some(linked), "p-2"), entry(Some(text("system")), "p-1")],
        cursor_before: None,
        live: false,
        days: false,
        date_only: false,
    });

    let got = label_pass(&engine, Role::Viewer, &body).await;
    assert_eq!(got, labelled(&[("p-1", "p-1"), ("p-2", "p-2")]));
    assert_eq!(owner.calls(), [["p-1", "p-2"]]);
}

/// An unlinked cell labelled with a player whose id is its text is asked as a linked one is;
/// a labelled cell whose text is not the ref's id is not.
#[tokio::test(start_paused = true)]
async fn an_unlinked_labelled_cell_is_asked_when_its_text_is_the_id() {
    let owner = Chunked::serving(label_owner(player_label(Role::Viewer)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    let tagged = |id: &str, value: &str| Cell { label: Some(player_ref(id)), ..text(value) };
    let body = Primitive::PropertyList(PropertyList {
        items: vec![("Owner".to_string(), tagged("p-1", "p-1")), ("Friend".to_string(), tagged("p-2", "Bjorn"))],
        columns: 1,
        item: None,
        code: None,
    });

    let got = label_pass(&engine, Role::Viewer, &body).await;
    assert_eq!(got, labelled(&[("p-1", "p-1")]));
    assert_eq!(owner.calls(), [["p-1"]]);
}

/// A label answer holding a cell with both a link and a label is refused whole: the pass
/// labels nothing of the kind.
#[tokio::test(start_paused = true)]
async fn a_label_answer_with_a_linked_and_labelled_cell_labels_nothing() {
    let both = Cell { label: Some(player_ref("p-1")), ..player_link("p-1", "Anna#1") };
    let owner = Recording::new(
        label_owner(player_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(BTreeMap::from([("p-1".to_string(), both)]))))],
    );
    let engine = sourced(vec![owner.clone()]).await;

    assert!(label_pass(&engine, Role::Viewer, &players_table(drawn_rows())).await.is_empty());
    assert_eq!(owner.calls().len(), 1);
}

/// A label that errors, answers another primitive, times out, sits above the operator's role
/// or leaves an id out labels nothing of it, and the pass has no failure to report: the ref
/// draws its plain id with no banner. A denied label makes no call.
#[tokio::test(start_paused = true)]
async fn a_failed_timed_out_denied_or_missing_label_leaves_the_plain_id() {
    let table = || players_table(drawn_rows());
    for (planned, why) in [(ChunkAnswer::Fail, "an error"), (ChunkAnswer::Wrong, "another primitive")] {
        let plan = [("p-1", Duration::ZERO, planned)];
        let owner = Chunked::serving(label_owner(player_label(Role::Viewer)), &plan);
        let engine = sourced(vec![owner.clone()]).await;
        assert!(label_pass(&engine, Role::Viewer, &table()).await.is_empty(), "{why}");
        assert_eq!(owner.calls().len(), 1, "{why}");
    }

    let late = CHUNKED_DEADLINE * 11 / 10;
    let plan = [("p-1", late, ChunkAnswer::Cells)];
    let owner = Chunked::serving(label_owner(player_label(Role::Viewer)), &plan);
    let engine = sourced(vec![owner.clone()]).await;
    let start = tokio::time::Instant::now();
    assert!(label_pass(&engine, Role::Viewer, &table()).await.is_empty(), "a late label");
    assert!(start.elapsed() < late, "the label is dropped at its deadline: {:?}", start.elapsed());

    let owner = Chunked::serving(label_owner(player_label(Role::Admin)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    assert!(label_pass(&engine, Role::Operator, &table()).await.is_empty(), "a denied label");
    assert!(owner.calls().is_empty(), "a label above the operator's role is never called");
    assert_eq!(label_pass(&engine, Role::Admin, &table()).await, labelled(&[("p-1", "p-1"), ("p-2", "p-2")]));

    let partial = BTreeMap::from([("p-2".to_string(), text("Bjorn#2"))]);
    let owner = Recording::new(
        label_owner(player_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(partial)))],
    );
    let engine = sourced(vec![owner]).await;
    assert_eq!(label_pass(&engine, Role::Viewer, &table()).await, labelled(&[("p-2", "Bjorn#2")]));
}

/// The pass reads the refs the body draws as their raw id: each cell, at any depth of its
/// `more`, whose entity link's id is its text. A row's entity and a linked cell drawing other
/// text add nothing, and a column answer is no body.
#[test]
fn labels_read_refs_from_the_body_only() {
    let mut rows = drawn_rows();
    rows[0].cells.push(player_link("p-9", "Anna"));
    rows[2].cells[1].more.push(player_link("p-3", "p-3"));
    rows.push(table_row(Some(("player", "p-8")), "Bob"));
    let got = labels::refs(&players_table(rows));
    let expected = BTreeMap::from([
        ("guild".to_string(), vec!["g-7".to_string()]),
        ("player".to_string(), vec!["p-1".to_string(), "p-3".to_string(), "p-2".to_string()]),
    ]);
    assert_eq!(got, expected);
    let one = labels::refs(&Primitive::Cell(player_link("p-9", "p-9")));
    assert_eq!(one, BTreeMap::from([("player".to_string(), vec!["p-9".to_string()])]));
    assert!(labels::refs(&Primitive::Cell(player_link("p-9", "Anna"))).is_empty());
    assert!(labels::refs(&Primitive::ColumnCells(BTreeMap::from([("p-1".to_string(), player_link("p-1", "p-1"))]))).is_empty());
}

/// A body whose only linked cell draws a name, not the raw id, asks for no label.
#[tokio::test(start_paused = true)]
async fn a_cell_whose_text_is_not_the_raw_id_gets_no_label_call() {
    let owner = Chunked::serving(label_owner(player_label(Role::Viewer)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    let rows = vec![Row { cells: vec![player_link("p-1", "Anna")], ..table_row(Some(("player", "p-1")), "Anna") }];

    assert!(label_pass(&engine, Role::Viewer, &players_table(rows)).await.is_empty());
    assert!(owner.calls().is_empty(), "{:?}", owner.calls());
}

/// Two slots of one page each draw one player: a slot's label pass asks for the refs of its
/// own body only and draws the answered label. A failed label draws the plain id and adds no
/// banner or alert to the slot.
#[tokio::test(flavor = "multi_thread")]
async fn each_slot_labels_only_the_refs_its_own_body_draws() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-label-slot");
    let cookie = operator_cookie(&pool, &user).await;
    let slot = |id: &str| contribution(id, Point::Page("players".to_string()), Role::Viewer);
    let drawing = |id: &str| players_table(vec![Row { cells: vec![player_link(id, id)], ..table_row(None, id) }]);
    let players = Recording::new(
        module("players", vec![slot("left"), slot("right")], Vec::new(), false),
        &[("left", answer(drawing("p-1"))), ("right", answer(drawing("p-2")))],
    );
    let handles = BTreeMap::from([("p-1".to_string(), text("Anna#1")), ("p-2".to_string(), text("Bjorn#2"))]);
    let owner = Recording::new(
        label_owner(player_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(handles)))],
    );
    let engine = Arc::new(sourced(vec![players.clone(), owner.clone()]).await);

    let (status, left) = portal_get(&engine, &st, &cookie, "/admin/_panel/players/left").await;
    assert_eq!(status, StatusCode::OK, "{left}");
    assert!(left.contains(">Anna#1</a>") && !left.contains("Bjorn#2"), "{left}");
    let (status, right) = portal_get(&engine, &st, &cookie, "/admin/_panel/players/right").await;
    assert_eq!(status, StatusCode::OK, "{right}");
    assert!(right.contains(">Bjorn#2</a>") && !right.contains("Anna#1"), "{right}");
    let asked: Vec<Vec<String>> = owner.calls().into_iter().map(|q| q.refs).collect();
    assert_eq!(asked, [["p-1"], ["p-2"]]);

    owner.answer("handle", Answer::Fail(opsapi::Error::unavailable("handles down")));
    let (status, failed) = portal_get(&engine, &st, &cookie, "/admin/_panel/players/left").await;
    assert_eq!(status, StatusCode::OK, "{failed}");
    assert_eq!(owner.calls().len(), 3, "the failed label was asked");
    assert!(failed.contains(">p-1</a>") && !failed.contains("Anna#1"), "the id is drawn: {failed}");
    assert!(!failed.contains("banner") && !failed.contains("alert"), "a failed label adds no banner: {failed}");

    cleanup_user(&pool, &user).await;
}

/// A slot gone stale on its cached copy still draws the labels of the refs that copy draws.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_slot_still_draws_its_labels() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-label-stale");
    let cookie = operator_cookie(&pool, &user).await;
    let page = ContributionDecl {
        cache_ttl_s: Some(3600),
        ..contribution("list", Point::Page("players".to_string()), Role::Viewer)
    };
    let table = players_table(vec![Row { cells: vec![player_link("p-1", "p-1")], ..table_row(None, "p-1") }]);
    let players = Recording::new(module("players", vec![page], Vec::new(), false), &[("list", answer(table))]);
    let handles = BTreeMap::from([("p-1".to_string(), text("Anna#1"))]);
    let owner = Recording::new(
        label_owner(player_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(handles)))],
    );
    let engine = Arc::new(sourced(vec![players.clone(), owner.clone()]).await);

    let (_, raw) = portal_get(&engine, &st, &cookie, PLAYERS_PANEL).await;
    assert!(raw.contains(r#"data-state="ok""#) && raw.contains(">Anna#1</a>"), "{raw}");

    players.answer("list", Answer::Fail(opsapi::Error::unavailable("player store down")));
    let (status, raw) = portal_get(&engine, &st, &cookie, PLAYERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"data-state="stale""#), "{raw}");
    assert!(raw.contains(">Anna#1</a>"), "the stale copy draws its label: {raw}");
    assert_eq!(owner.calls().len(), 2, "each response runs its own label pass");

    cleanup_user(&pool, &user).await;
}

/// `Point::EntityLabel` places nowhere: its own panel URL is refused as not found without
/// calling it, as a list column's is.
#[tokio::test(flavor = "multi_thread")]
async fn an_entity_labels_own_panel_url_is_not_found_and_never_called() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-label-404");
    let cookie = operator_cookie(&pool, &user).await;
    let owner = Recording::new(
        label_owner(player_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(BTreeMap::new())))],
    );
    let engine = Arc::new(sourced(vec![owner.clone()]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/accounts/handle").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(raw.contains("is an entity label; the refs it names draw it"), "{raw}");
    assert!(owner.calls().is_empty(), "the refused label is never called");

    cleanup_user(&pool, &user).await;
}

// ---- panels::resolve --------------------------------------------------------------

/// One module `m` behind one source serving `decl` with `actions`, answering `answer`.
async fn single(
    decl: ContributionDecl,
    actions: Vec<ActionDecl>,
    writes: bool,
    answer: Answer,
) -> (Engine, Arc<Recording>) {
    let id = decl.id.clone();
    let rec = Recording::new(module("m", vec![decl], actions, writes), &[(id.as_str(), answer)]);
    let provider: Arc<dyn controlplane::Provider> = rec.clone();
    let source = Source { peer: "m-svc".to_string(), face: Arc::new(controlplane::LocalFace::new(vec![provider])) };
    let engine = Engine::new();
    engine.install(Snapshot::seeded(vec![source], None));
    refresh_once(&engine).await;
    (engine, rec)
}

async fn resolve(engine: &Engine, decl: &ContributionDecl) -> panels::PanelView {
    resolve_refs(engine, decl, &[]).await
}

async fn resolve_refs(engine: &Engine, decl: &ContributionDecl, refs: &[&str]) -> panels::PanelView {
    let query = PanelQuery {
        module: "m".to_string(),
        contribution: decl.id.clone(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: refs.iter().map(|r| r.to_string()).collect(),
    };
    let operator = Operator { login: "ops".to_string(), role: Role::Admin };
    panels::resolve(engine, &engine.snapshot(), &operator, "m", decl, query).await
}

/// On a module that does not write, an implemented `TableRow` or `PanelTool` action that is
/// not a link makes its table panel readonly; the same action with `implemented: false`
/// leaves it ok.
#[tokio::test]
async fn an_unimplemented_row_or_tool_action_is_no_write_affordance() {
    let decl = contribution("list", Point::Page("players".to_string()), Role::Viewer);
    let points = [ActionPoint::TableRow("list".to_string()), ActionPoint::PanelTool("list".to_string())];
    for point in points {
        for (implemented, want) in [(false, PanelState::Ok), (true, PanelState::Readonly)] {
            let action = action_decl("ban", point.clone(), implemented);
            let table = answer(players_table(mixed_rows()));
            let (engine, _) = single(decl.clone(), vec![action], false, table).await;
            let view = resolve(&engine, &decl).await;
            assert_eq!(view.state, want, "{point:?} implemented: {implemented}");
        }
    }
}

/// A page panel answering `ColumnCells` is an error with nothing cached; with a cached
/// copy it is stale on that copy, the error kept.
#[tokio::test]
async fn a_page_panel_answering_column_cells_is_an_error_or_stale_on_its_cache() {
    let cells = || answer(Primitive::ColumnCells(BTreeMap::from([("p-1".to_string(), text("12"))])));
    let cold = contribution("summary", Point::Page("players".to_string()), Role::Viewer);
    let (engine, rec) = single(cold.clone(), Vec::new(), true, cells()).await;
    let view = resolve(&engine, &cold).await;
    assert_eq!(view.state, PanelState::Error);
    assert!(view.body.is_none());
    assert!(view.error.as_deref().is_some_and(|e| e.contains("answered ColumnCells")), "{:?}", view.error);
    assert_eq!(rec.calls().len(), 1);

    let warm = ContributionDecl { cache_ttl_s: Some(3600), ..cold };
    let props = Primitive::PropertyList(PropertyList {
        items: vec![("Level".to_string(), text("12"))],
        columns: 1,
        item: None,
        code: None,
    });
    let (engine, rec) = single(warm.clone(), Vec::new(), true, answer(props.clone())).await;
    assert_eq!(resolve(&engine, &warm).await.state, PanelState::Ok, "the first answer is cached");
    rec.answer("summary", cells());
    let view = resolve(&engine, &warm).await;
    assert_eq!(view.state, PanelState::Stale);
    assert_eq!(view.body.map(|b| b.primitive), Some(props), "the cached copy, never the cells");
    assert!(view.error.as_deref().is_some_and(|e| e.contains("answered ColumnCells")), "{:?}", view.error);
}

/// A table or queue filter on a key its tab declares draws; one on a key it does not declare
/// is an error naming the key, since the panel route drops that key and the filter could
/// never narrow.
#[tokio::test]
async fn a_panel_filter_on_an_undeclared_key_is_an_error() {
    let filter = |key: &str| controlplane::FilterDef {
        key: key.to_string(),
        label: key.to_string(),
        kind: controlplane::FilterKind::Text,
    };
    let table = |keys: &[&str]| {
        let mut table = players_table(vec![table_row(None, "Anna")]);
        if let Primitive::DataTable(t) = &mut table {
            t.filters = keys.iter().map(|k| filter(k)).collect();
        }
        answer(table)
    };
    let queue = |keys: &[&str]| {
        answer(Primitive::WorkQueue(controlplane::WorkQueue {
            states: Vec::new(),
            selected: String::new(),
            items: Vec::new(),
            item_label: "Id".to_string(),
            item_noun: controlplane::Noun { one: "item".to_string(), many: "items".to_string() },
            columns: Vec::new(),
            page: PageInfo { next_cursor: None, size: 25, total: None },
            filters: keys.iter().map(|k| filter(k)).collect(),
            search_placeholder: None,
            selectable: false,
        }))
    };
    let (kind, tab, tab_label) = ("player".to_string(), "items".to_string(), "Items".to_string());
    let point = Point::EntityTab { kind, tab, tab_label, columns: 1, params: vec!["owner".to_string()] };
    let decl = contribution("items", point, Role::Viewer);
    let (engine, rec) = single(decl.clone(), Vec::new(), false, table(&["owner"])).await;
    let view = resolve(&engine, &decl).await;
    assert_eq!(view.state, PanelState::Ok, "a declared filter key draws: {:?}", view.error);

    for (what, body) in [("table", table(&["owner", "type"])), ("queue", queue(&["type"]))] {
        rec.answer("items", body);
        let view = resolve(&engine, &decl).await;
        assert_eq!(view.state, PanelState::Error, "{what}");
        assert!(view.body.is_none(), "{what}");
        let named = view.error.as_deref().is_some_and(|e| e.contains("filter \"type\" is not a param"));
        assert!(named, "{what}: {:?}", view.error);
    }
}

/// A panel answering a cell that holds both a link and a label, at the top or inside another
/// cell's `more`, is an error with no body.
#[tokio::test]
async fn a_panel_answering_a_linked_and_labelled_cell_is_an_error() {
    let decl = contribution("summary", Point::Page("players".to_string()), Role::Viewer);
    let both = Cell { label: Some(player_ref("p-1")), ..player_link("p-1", "p-1") };
    let nested = Cell { more: vec![both.clone()], ..text("Level 12") };
    for (c, at) in [(both, "top"), (nested, "more")] {
        let props = Primitive::PropertyList(PropertyList {
            items: vec![("Owner".to_string(), c)],
            columns: 1,
            item: None,
            code: None,
        });
        let (engine, _) = single(decl.clone(), Vec::new(), true, answer(props)).await;
        let view = resolve(&engine, &decl).await;
        assert_eq!(view.state, PanelState::Error, "{at}");
        assert!(view.body.is_none(), "{at}");
        let error = view.error.as_deref();
        assert!(error.is_some_and(|e| e.contains("both a link and a label")), "{at}: {error:?}");
    }
}

/// Queries that differ only in `refs` never share a cached copy: with `["a", "b"]` cached, a
/// failing call for `["ab"]` or for no refs is an error, and one for `["a", "b"]` is stale on it.
#[tokio::test]
async fn panel_queries_differing_only_in_refs_cache_apart() {
    let decl = ContributionDecl {
        cache_ttl_s: Some(3600),
        ..contribution("summary", Point::Page("players".to_string()), Role::Viewer)
    };
    let props = Primitive::PropertyList(PropertyList {
        items: vec![("Level".to_string(), text("12"))],
        columns: 1,
        item: None,
        code: None,
    });
    let (engine, rec) = single(decl.clone(), Vec::new(), true, answer(props)).await;
    assert_eq!(resolve_refs(&engine, &decl, &["a", "b"]).await.state, PanelState::Ok);

    rec.answer("summary", Answer::Fail(opsapi::Error::unavailable("summary store down")));
    for refs in [&["ab"][..], &[]] {
        assert_eq!(resolve_refs(&engine, &decl, refs).await.state, PanelState::Error, "refs {refs:?}");
    }
    assert_eq!(resolve_refs(&engine, &decl, &["a", "b"]).await.state, PanelState::Stale);
}

/// An entity tab declared with `columns: 2` lays its panels out in a two-column grid; a
/// one-column tab does not.
fn kpi_tile(series: Vec<f64>, capacity: Option<(f64, f64)>) -> KpiTile {
    KpiTile {
        label: "Online".to_string(),
        value: "12".to_string(),
        unit: None,
        delta: None,
        series,
        spark: Palette::Chart1,
        capacity,
        link: None,
    }
}

/// A `KpiTiles` answer with no tiles resolves to the empty state; one with a tile is ok.
#[tokio::test]
async fn an_empty_kpi_tiles_answer_resolves_empty() {
    let decl = contribution("tiles", Point::Page("overview".to_string()), Role::Viewer);
    for (tiles, want) in [(Vec::new(), PanelState::Empty), (vec![kpi_tile(vec![1.0], None)], PanelState::Ok)] {
        let count = tiles.len();
        let (engine, _) = single(decl.clone(), Vec::new(), false, answer(Primitive::KpiTiles(tiles))).await;
        assert_eq!(resolve(&engine, &decl).await.state, want, "{count} tile(s)");
    }
}

/// A non-finite series value or capacity in any tile of a `KpiTiles` answer reaches the portal
/// as 0.
#[tokio::test]
async fn every_kpi_tiles_tile_is_made_finite() {
    let decl = contribution("tiles", Point::Page("overview".to_string()), Role::Viewer);
    let tiles = vec![kpi_tile(vec![1.0], None), kpi_tile(vec![f64::NAN, 2.0], Some((f64::INFINITY, 10.0)))];
    let (engine, _) = single(decl.clone(), Vec::new(), false, answer(Primitive::KpiTiles(tiles))).await;
    let view = resolve(&engine, &decl).await;
    let Some(Primitive::KpiTiles(tiles)) = view.body.map(|b| b.primitive) else {
        panic!("a KpiTiles body in state {:?}", view.state)
    };
    assert_eq!(tiles[1].series, [0.0, 2.0]);
    assert_eq!(tiles[1].capacity, Some((0.0, 10.0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_two_column_entity_tab_draws_a_grid() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-grid");
    let cookie = operator_cookie(&pool, &user).await;
    let tab = |id: &str, columns: u8| {
        let (kind, tab, tab_label, params) = ("player".to_string(), id.to_string(), id.to_string(), Vec::new());
        let point = Point::EntityTab { kind, tab, tab_label, columns, params };
        contribution(id, point, Role::Viewer)
    };
    let kind = EntityKindDecl { kind: "player".to_string(), label: "Player".to_string(), icon: String::new() };
    let manifest = Manifest {
        entity_kinds: vec![kind],
        ..module("players", vec![tab("stats", 2), tab("notes", 1)], Vec::new(), false)
    };
    let provider: Arc<dyn controlplane::Provider> = Recording::new(manifest, &[]);
    let engine = Arc::new(sourced(vec![provider]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1?tab=stats").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<div class="grid g-2">"#), "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1?tab=notes").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(!raw.contains(r#"<div class="grid g-2">"#), "{raw}");

    cleanup_user(&pool, &user).await;
}

/// A table row opens its entity page only when its kind has an `EntityHeader`: a `guild`
/// row, whose kind has none, keeps its row-action menu without becoming a link.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_is_clickable_only_when_its_kind_has_an_entity_header() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-row-link");
    let cookie = operator_cookie(&pool, &user).await;
    let page = contribution("list", Point::Page("players".to_string()), Role::Viewer);
    let header = contribution("header", Point::EntityHeader("player".to_string()), Role::Viewer);
    let inspect = action_decl("guild.inspect", ActionPoint::RowAction("guild".to_string()), true);
    let provider: Arc<dyn controlplane::Provider> = Recording::new(
        module("players", vec![page, header], vec![inspect], true),
        &[("list", answer(players_table(mixed_rows())))],
    );
    let engine = Arc::new(sourced(vec![provider]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, PLAYERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<tr class="clickable" data-href="&#x2f;admin&#x2f;e&#x2f;player&#x2f;p-1">"#), "{raw}");
    assert!(raw.contains(r#"<tr class="clickable" data-href="&#x2f;admin&#x2f;e&#x2f;player&#x2f;p-2">"#), "{raw}");
    assert_eq!(raw.matches(r#"<tr class="clickable""#).count(), 2, "only the player rows open a page: {raw}");
    assert!(!raw.contains("&#x2f;e&#x2f;guild"), "a kind with no EntityHeader has no entity page: {raw}");
    let menu = r#"data-menu-url="&#x2f;admin&#x2f;_menu&#x2f;guild&#x2f;g-7""#;
    assert!(raw.contains(menu), "the guild row keeps its menu: {raw}");

    cleanup_user(&pool, &user).await;
}

/// A face whose `cp.manifests` fails once `down` is set, as a peer that stopped answering.
struct Flaky {
    inner: controlplane::LocalFace,
    down: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl controlplane::ControlPlane for Flaky {
    async fn manifests(&self) -> Result<Vec<Manifest>, opsapi::Error> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(opsapi::Error::unavailable("peer down"));
        }
        self.inner.manifests().await
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.inner.panel(req).await
    }

    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        self.inner.search(req).await
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.inner.invoke(req).await
    }

    async fn prepare(&self, req: controlplane::PrepareCall) -> Result<Then, opsapi::Error> {
        self.inner.prepare(req).await
    }
}

/// The row menu of a module whose source missed the latest refresh marks its group
/// unavailable, `data-state="error"`, and draws its items disabled; a healthy module's group
/// is unchanged and `data-state="ok"`. The menu root stays `ok`: the down source has answered
/// before, so its module is drawn.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_menu_group_of_a_down_module_is_unavailable_and_disabled() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-menu-down");
    let cookie = operator_cookie(&pool, &user).await;
    let row_action = |id: &str| action_decl(id, ActionPoint::RowAction("player".to_string()), true);
    let face = |name: &str, action: &str| {
        let provider: Arc<dyn controlplane::Provider> =
            Recording::new(module(name, Vec::new(), vec![row_action(action)], true), &[]);
        Arc::new(Flaky {
            inner: controlplane::LocalFace::new(vec![provider]),
            down: std::sync::atomic::AtomicBool::new(false),
        })
    };
    let (accounts, wallet) = (face("accounts", "suspend"), face("wallet", "grant"));
    let engine = Arc::new(Engine::new());
    let sources = [("accounts-svc", accounts.clone()), ("wallet-svc", wallet.clone())]
        .into_iter()
        .map(|(peer, face)| Source { peer: peer.to_string(), face })
        .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    wallet.down.store(true, std::sync::atomic::Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(engine.snapshot().module_ok("accounts"));
    assert!(!engine.snapshot().module_ok("wallet"), "wallet keeps its last-good manifest, unhealthy");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_menu/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.starts_with(r#"<div class="menu" data-menu-popup="" data-state="ok">"#), "{raw}");
    let unavailable = r#"<span style="color:var(--err)">unavailable</span>"#;
    let (accounts_group, wallet_group) = raw.split_once(r#"<div class="menu-sep">"#).expect("two groups");
    assert!(accounts_group.contains("<span>accounts</span>") && !accounts_group.contains(unavailable), "{raw}");
    assert!(accounts_group.contains(r#"<button type="button" class="menu-item""#), "{raw}");
    assert!(accounts_group.contains(r#"<div class="menu-group" data-state="ok">"#), "{raw}");
    assert!(!accounts_group.contains(r#"data-state="error""#), "{raw}");
    assert!(wallet_group.contains(r#"<div class="menu-group" data-state="error">"#), "{raw}");
    assert!(wallet_group.contains("<span>wallet</span>") && wallet_group.contains(unavailable), "{raw}");
    assert!(
        wallet_group.contains(
            r#"<div class="menu-item disabled" title="wallet module unavailable" data-refused-action="wallet/grant" data-refusal="module-down">"#
        ),
        "{raw}"
    );
    assert!(!wallet_group.contains("<button"), "a down module's item is not actionable: {raw}");

    cleanup_user(&pool, &user).await;
}

/// A manifest source that has never answered draws no module, so the page root and the row
/// menu root carry `data-state="error"` while the answered module's group stays `ok`; once the
/// source answers, both roots are `ok`. A source answering an empty manifest list has
/// answered: it draws nothing and keeps the roots `ok`.
#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_never_answered_marks_the_page_and_menu_root_error() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-root-incomplete");
    let cookie = operator_cookie(&pool, &user).await;
    let row_action = |id: &str| action_decl(id, ActionPoint::RowAction("player".to_string()), true);
    let face = |name: &str, action: &str| flaky(vec![Recording::new(module(name, Vec::new(), vec![row_action(action)], true), &[])]);
    let (accounts, wallet) = (face("accounts", "suspend"), face("wallet", "grant"));
    wallet.down.store(true, std::sync::atomic::Ordering::SeqCst);
    let engine = Arc::new(Engine::new());
    let sources = [("accounts-svc", accounts), ("wallet-svc", wallet.clone()), ("empty-svc", flaky(Vec::new()))]
        .into_iter()
        .map(|(peer, face)| Source { peer: peer.to_string(), face })
        .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    assert!(engine.snapshot().module_ok("accounts"));
    assert!(engine.snapshot().route("wallet").is_none(), "wallet-svc has never answered");
    assert!(!engine.snapshot().complete());

    let page_root = |state: &str| format!(r#"<div class="app" data-state="{state}">"#);
    let menu_root = |state: &str| format!(r#"<div class="menu" data-menu-popup="" data-state="{state}">"#);
    let (status, page) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&page_root("error")), "{page}");
    let (status, menu) = portal_get(&engine, &st, &cookie, "/admin/_menu/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{menu}");
    assert!(menu.starts_with(&menu_root("error")), "{menu}");
    assert!(menu.contains(r#"<div class="menu-group" data-state="ok"><span>accounts</span>"#), "{menu}");
    assert!(!menu.contains("<span>wallet</span>"), "a source that never answered draws no group: {menu}");

    wallet.down.store(false, std::sync::atomic::Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(engine.snapshot().complete());
    let (status, page) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&page_root("ok")), "{page}");
    let (status, menu) = portal_get(&engine, &st, &cookie, "/admin/_menu/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{menu}");
    assert!(menu.starts_with(&menu_root("ok")) && menu.contains("<span>wallet</span>"), "{menu}");

    cleanup_user(&pool, &user).await;
}

/// A face over `modules`, one provider each, that the test can take down.
fn flaky(modules: Vec<Arc<Recording>>) -> Arc<Flaky> {
    let providers = modules.into_iter().map(|m| m as Arc<dyn controlplane::Provider>).collect();
    Arc::new(Flaky { inner: controlplane::LocalFace::new(providers), down: std::sync::atomic::AtomicBool::new(false) })
}

fn player_tab(id: &str, tab: &str) -> ContributionDecl {
    let (kind, tab, tab_label) = ("player".to_string(), tab.to_string(), tab.to_string());
    contribution(id, Point::EntityTab { kind, tab, tab_label, columns: 1, params: Vec::new() }, Role::Viewer)
}

/// `module` declaring the `player` entity kind.
fn player_owner(module: Manifest) -> Manifest {
    let player =
        controlplane::EntityKindDecl { kind: "player".to_string(), label: "Player".to_string(), icon: String::new() };
    Manifest { entity_kinds: vec![player], ..module }
}

/// The `<button class="tab ..">` of tab `id` in an entity page.
fn tab_button<'a>(raw: &'a str, id: &str) -> &'a str {
    let href = format!(r#"data-href="&#x2f;admin&#x2f;e&#x2f;player&#x2f;p-1?tab={id}""#);
    let at = raw.find(&href).unwrap_or_else(|| panic!("tab {id} in {raw}"));
    &raw[at..at + raw[at..].find("</button>").expect("the tab closes")]
}

/// A tab whose module's source missed the latest refresh draws the error dot; a healthy
/// module's tab does not.
#[tokio::test(flavor = "multi_thread")]
async fn a_tab_of_a_down_module_draws_the_error_dot() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-down");
    let cookie = operator_cookie(&pool, &user).await;
    let accounts = player_owner(module("accounts", vec![player_tab("profile", "profile")], Vec::new(), true));
    let accounts = flaky(vec![Recording::new(accounts, &[])]);
    let count = Point::EntityTabCount { kind: "player".to_string(), tab: "wallet".to_string() };
    let wallet_tab = vec![player_tab("balances", "wallet"), contribution("balance-count", count, Role::Viewer)];
    let wallet = module("wallet", wallet_tab, Vec::new(), true);
    let wallet = flaky(vec![Recording::new(wallet, &[])]);
    let engine = Arc::new(Engine::new());
    let sources = [("accounts-svc", accounts.clone()), ("wallet-svc", wallet.clone())]
        .into_iter()
        .map(|(peer, face)| Source { peer: peer.to_string(), face: face as Arc<dyn controlplane::ControlPlane> })
        .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    wallet.down.store(true, Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(!engine.snapshot().module_ok("wallet"));

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let dot = r#"<span class="dot err" title="module unavailable"></span>"#;
    let again = "a down tab loads no count that would dot it again";
    assert!(!tab_button(&raw, "wallet").contains("balance-count"), "{again}: {raw}");
    assert!(tab_button(&raw, "wallet").contains(dot), "{raw}");
    assert!(!tab_button(&raw, "profile").contains(dot), "{raw}");

    cleanup_user(&pool, &user).await;
}

/// A contribution declaring `readonly` draws the read-only state with its own text in a
/// module that writes, and its tab shows the lock; a tab without one shows none.
#[tokio::test(flavor = "multi_thread")]
async fn a_readonly_decl_forces_the_readonly_state_with_its_text() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-readonly-decl");
    let cookie = operator_cookie(&pool, &user).await;
    let reason = "Read-only: storage exposes saves for inspection only.";
    let saves = ContributionDecl { readonly: Some(reason.to_string()), ..player_tab("saves", "saves") };
    let storage = player_owner(module("storage", vec![saves, player_tab("quota", "quota")], Vec::new(), true));
    let props = || {
        let items = vec![("Slots".to_string(), text("3"))];
        Primitive::PropertyList(PropertyList { items, columns: 1, item: None, code: None })
    };
    let storage = Recording::new(storage, &[("saves", answer(props())), ("quota", answer(props()))]);
    let engine = Arc::new(sourced(vec![storage as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let lock = r#"<span class="muted" title="read-only">"#;
    assert!(tab_button(&raw, "saves").contains(lock), "{raw}");
    assert!(!tab_button(&raw, "quota").contains(lock), "{raw}");

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/saves?entity=player:p-1").await;
    assert!(raw.contains(r#"data-state="readonly""#), "{raw}");
    assert!(raw.contains(&format!("{reason}</div>")), "the declared text is the banner: {raw}");
    assert!(!raw.contains("does not accept remote edits"), "{raw}");
    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/quota?entity=player:p-1").await;
    assert!(raw.contains(r#"data-state="ok""#), "{raw}");

    cleanup_user(&pool, &user).await;
}

/// The selected tab's `EntityTabTile` contributions of the page's kind draw in the tiles row
/// above its panels; another tab's and another kind's draw nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_selected_tabs_tiles_draw_above_its_panels() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-tiles");
    let cookie = operator_cookie(&pool, &user).await;
    let tile = |id: &str, kind: &str, tab: &str| {
        contribution(id, Point::EntityTabTile { kind: kind.to_string(), tab: tab.to_string() }, Role::Viewer)
    };
    let contributions = vec![
        player_tab("items", "items"),
        player_tab("history", "history"),
        tile("items-tile", "player", "items"),
        tile("history-tile", "player", "history"),
        tile("guild-tile", "guild", "items"),
    ];
    let inventory = player_owner(module("inventory", contributions, Vec::new(), false));
    let engine = Arc::new(sourced(vec![Recording::new(inventory, &[]) as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1?tab=items").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let url = |id: &str| format!("&#x2f;admin&#x2f;_panel&#x2f;inventory&#x2f;{id}?");
    let at = raw.find(r#"<div class="grid g-tiles""#).unwrap_or_else(|| panic!("a tiles row in {raw}"));
    let row = &raw[at..at + raw[at..].find(&url("items")).expect("the tab's panel follows its tiles")];
    assert!(row.contains(&url("items-tile")), "{row}");
    for other in ["history-tile", "guild-tile"] {
        assert!(!raw.contains(&url(other)), "{other} draws on the items tab: {raw}");
    }

    cleanup_user(&pool, &user).await;
}

async fn portal_post(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
) -> (StatusCode, String) {
    let portal = crate::routes::Portal { st: st.clone(), engine: engine.clone() };
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = crate::routes::router(portal).oneshot(req).await.unwrap();
    let status = resp.status();
    (status, body_string(resp).await)
}

/// A tool on a contribution declaring `readonly` draws disabled with the declared text, and
/// its POST is refused with that text before the provider is called, in a module that writes.
#[tokio::test(flavor = "multi_thread")]
async fn a_tool_on_a_readonly_contribution_is_disabled_and_its_post_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-readonly-tool");
    let cookie = operator_cookie(&pool, &user).await;
    let reason = "Read-only: storage exposes saves for inspection only.";
    let saves = ContributionDecl { readonly: Some(reason.to_string()), ..player_tab("saves", "saves") };
    let wipe = action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true);
    let storage = player_owner(module("storage", vec![saves], vec![wipe], true));
    let items = vec![("Slots".to_string(), text("3"))];
    let props = Primitive::PropertyList(PropertyList { items, columns: 1, item: None, code: None });
    let storage = Recording::new(storage, &[("saves", answer(props))]);
    let engine = Arc::new(sourced(vec![storage.clone() as Arc<dyn controlplane::Provider>]).await);

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/saves?entity=player:p-1").await;
    assert!(raw.contains(&format!(r#"disabled title="{reason}""#)), "{raw}");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/storage/wipe", "_csrf=csrf").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{raw}");
    assert!(raw.contains(reason), "{raw}");
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 0, "a refused write never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A POST of an action id its module never declared is the portal's 404 naming
/// `<module>/<action>`, and the provider is never invoked: the portal's own lookup is the
/// only guard, controlplane does not refuse an undeclared id.
#[tokio::test(flavor = "multi_thread")]
async fn a_post_of_an_undeclared_action_is_a_404_and_never_reaches_the_provider() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undeclared-action");
    let cookie = operator_cookie(&pool, &user).await;
    let wipe = action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true);
    let storage = player_owner(module("storage", vec![player_tab("saves", "saves")], vec![wipe], true));
    let storage = Recording::new(storage, &[]);
    let engine = Arc::new(sourced(vec![storage.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) =
        portal_post(&engine, &st, &cookie, "/admin/_action/storage/save.download", "_csrf=csrf").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(raw.contains("storage&#x2f;save.download: not found"), "{raw}");
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 0, "an undeclared action never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A form of no fields switching between `modes`.
fn moded_spec(modes: Vec<controlplane::FormMode>) -> controlplane::FormSpec {
    controlplane::FormSpec {
        fields: Vec::new(),
        hidden: BTreeMap::new(),
        submit_label: "Apply".to_string(),
        note: None,
        revision: None,
        title: None,
        modes,
        reason: controlplane::ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// A mode running the action of its own id.
fn form_mode(id: &str, label: &str) -> controlplane::FormMode {
    let (id, label) = (id.to_string(), label.to_string());
    controlplane::FormMode { action: id.clone(), submit_label: label.clone(), id, label }
}

/// The `_form` instance id a drawn form posts.
fn form_id_of(raw: &str) -> String {
    let marker = r#"name="_form" value=""#;
    let at = raw.find(marker).unwrap_or_else(|| panic!("no form instance: {raw}")) + marker.len();
    raw[at..].split('"').next().unwrap().to_string()
}

/// A panel form's modes: an operator's GET draws only the modes it may use, picking the
/// first; a body naming no mode, or a mode the row does not hold, is refused before the
/// provider runs; a held mode invokes that mode's action.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_draws_the_admitted_modes_and_submits_the_posted_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-modes");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let burn = ActionDecl { min_role: Role::Admin, ..action_decl("burn", point.clone(), true) };
    let actions = vec![action_decl("grant", point.clone(), true), action_decl("revoke", point, true), burn];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
    let modes = vec![form_mode("grant", "Grant"), form_mode("revoke", "Revoke"), form_mode("burn", "Burn")];
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(moded_spec(modes))))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let panel = "/admin/_panel/ledger/funds?entity=player:p-1";

    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"data-mode="grant""#) && raw.contains(r#"data-mode="revoke""#), "{raw}");
    assert!(!raw.contains(r#"data-mode="burn""#), "an admin-only mode is not drawn to an operator: {raw}");
    assert!(raw.contains(r#"name="_mode" value="grant""#), "the first admitted mode is picked: {raw}");
    for (mode, why) in [("&_mode=burn", "a mode the row does not hold"), ("", "a body naming no mode")] {
        let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
        let body = format!("_csrf=csrf&_form={}{mode}", form_id_of(&raw));
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {raw}");
        assert!(ledger.invoked_actions().is_empty(), "{why} never reaches the provider");
    }
    let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
    let body = format!("_csrf=csrf&_form={}&_mode=revoke", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(ledger.invoked_actions(), vec!["revoke".to_string()], "the posted mode's action runs");

    cleanup_user(&pool, &user).await;
}

/// A claimed form row whose stored spec no longer decodes answers 503 and is released
/// before the answer, so it is not held for the claim window; the provider is never called.
#[tokio::test(flavor = "multi_thread")]
async fn an_undecodable_claimed_form_answers_503_and_is_released() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undecodable-form");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let grant = vec![action_decl("grant", point, true)];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], grant, true));
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(moded_spec(Vec::new()))))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    sqlx::query("UPDATE admin.forms SET spec = '{\"kind\":\"Form\"}'::jsonb WHERE id = $1")
        .bind(&form_id)
        .execute(&pool)
        .await
        .unwrap();
    let held = || async {
        sqlx::query_scalar::<_, bool>("SELECT claimed_at IS NOT NULL FROM admin.forms WHERE id = $1")
            .bind(&form_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let body = format!("_csrf=csrf&_form={form_id}");
    for attempt in ["the first submit", "a resubmit"] {
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{attempt}: {raw}");
        assert!(!held().await, "{attempt}: the undecodable row is released before the 503");
    }
    assert!(ledger.invoked_actions().is_empty(), "an undecodable row never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A claimed click row whose stored spec no longer decodes answers 503 and is released
/// before the answer, so it is not held for the claim window; the provider is never called.
#[tokio::test(flavor = "multi_thread")]
async fn an_undecodable_claimed_click_answers_503_and_is_released() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undecodable-click");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("player".to_string()), true)];
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), kick, true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let who = crate::engine::actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let entity = player_ref("p-1");
    let click_id = crate::engine::actions::click_row_id(&who, Some(&entity), None);
    crate::engine::forms::upsert_click(&pool, &click_id, &who, Some(&entity), None).await.unwrap();
    sqlx::query("UPDATE admin.forms SET spec = '{\"kind\":\"Unknown\"}'::jsonb WHERE id = $1")
        .bind(&click_id)
        .execute(&pool)
        .await
        .unwrap();
    let held = || async {
        sqlx::query_scalar::<_, bool>("SELECT claimed_at IS NOT NULL FROM admin.forms WHERE id = $1")
            .bind(&click_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    for attempt in ["the first click", "a repeated click"] {
        let body = "_csrf=csrf&_entity=player:p-1";
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{attempt}: {raw}");
        assert!(!held().await, "{attempt}: the undecodable click row is released before the 503");
    }
    assert!(ledger.invoked_actions().is_empty(), "an undecodable click row never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form`'s mode actions draw in no menu and are refused as a bare click; the
/// modal's form posted with a mode invokes that mode's action.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_mode_actions_run_only_from_the_form() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-modes");
    let cookie = operator_cookie(&pool, &user).await;
    let row = || ActionPoint::RowAction("player".to_string());
    let spec = moded_spec(vec![form_mode("credit", "Credit"), form_mode("debit", "Debit")]);
    let adjust = ActionDecl { then: Then::Form(spec), ..action_decl("adjust", row(), true) };
    let actions = vec![adjust, action_decl("credit", row(), true), action_decl("debit", row(), true)];
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), actions, true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_menu/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains("adjust"), "the form's action is in the menu: {raw}");
    assert!(!raw.contains("credit") && !raw.contains("debit"), "a mode action is in no menu: {raw}");
    let bare = "_csrf=csrf&_entity=player:p-1";
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/credit", bare).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(ledger.invoked_actions().is_empty(), "a bare click on a mode action never reaches the provider");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}&_mode=debit", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    assert_eq!(ledger.invoked_actions(), vec!["debit".to_string()], "the posted mode's action runs");

    cleanup_user(&pool, &user).await;
}

/// A form of one optional `note` field and a request id switching between `modes`.
fn request_id_spec(modes: Vec<controlplane::FormMode>) -> controlplane::FormSpec {
    let field = |key: &str, kind: controlplane::FieldKind| controlplane::Field {
        key: key.to_string(),
        label: key.to_string(),
        kind,
        required: false,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    };
    let fields = vec![field("note", controlplane::FieldKind::String), field("rid", controlplane::FieldKind::RequestId)];
    controlplane::FormSpec { fields, ..moded_spec(modes) }
}

/// The drawn request id field of a form posting as `form_id`: its value is that id, read-only
/// and with no `name`.
fn assert_request_id_drawn(raw: &str, form_id: &str) {
    let drawn = format!(r#"<input class="input mono" style="width:100%;max-width:520px" value="{form_id}" readonly>"#);
    assert!(raw.contains(&drawn), "the request id field shows the instance id: {raw}");
    assert!(!raw.contains(r#"name="rid""#), "the request id field posts nothing: {raw}");
}

/// A panel form's request id field shows the id of the instance it posts as, which the
/// submit sends as `request_id` whatever mode it picks; the field never enters the input, and
/// a body posting its key is refused before the provider runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_s_request_id_is_its_instance_id_and_never_its_input() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-rid");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let actions = vec![action_decl("grant", point.clone(), true), action_decl("revoke", point, true)];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
    let spec = request_id_spec(vec![form_mode("grant", "Grant"), form_mode("revoke", "Revoke")]);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let panel = "/admin/_panel/ledger/funds?entity=player:p-1";

    let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
    let hostile = format!("_csrf=csrf&_form={}&_mode=grant&rid=forged", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &hostile).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(ledger.invoked_actions().is_empty(), "a body posting the request id never reaches the provider");

    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    assert_request_id_drawn(&raw, &form_id);
    let body = format!("_csrf=csrf&_form={form_id}&_mode=revoke&note=hi");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].action, "revoke");
    assert_eq!(calls[0].request_id.as_deref(), Some(form_id.as_str()), "the drawn id is the one sent");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the request id never enters the input");

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form`'s request id field shows the id of the instance the modal posts as,
/// which the submit sends as `request_id`, and stays out of the input.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_request_id_is_its_instance_id_and_never_its_input() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-rid");
    let cookie = operator_cookie(&pool, &user).await;
    let row = || ActionPoint::RowAction("player".to_string());
    let spec = request_id_spec(Vec::new());
    let adjust = ActionDecl { then: Then::Form(spec), ..action_decl("adjust", row(), true) };
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    assert_request_id_drawn(&raw, &form_id);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].request_id.as_deref(), Some(form_id.as_str()), "the drawn id is the one sent");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the request id never enters the input");

    cleanup_user(&pool, &user).await;
}

/// The note-and-request-id form asking for a change note of `reason`.
fn reason_spec(reason: controlplane::ReasonReq) -> controlplane::FormSpec {
    controlplane::FormSpec {
        reason,
        reason_label: Some("Change note".to_string()),
        reason_hint: Some("Why? (recorded in the audit log)".to_string()),
        ..request_id_spec(Vec::new())
    }
}

/// A panel form with a required change note draws it as `_reason`; a submit without one is
/// a 422 naming the note and never reaches the provider, and one with it sends the trimmed
/// note as `InvokeCall::reason`, outside the input.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_s_required_reason_is_refused_when_missing_and_sent_when_given() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let actions = vec![action_decl("grant", ActionPoint::PanelForm("funds".to_string()), true)];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
    let spec = reason_spec(controlplane::ReasonReq::Required);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<input name="_reason" class="input""#), "the change note is drawn: {raw}");
    assert!(raw.contains(r#"placeholder="Why? (recorded in the audit log)""#), "{raw}");
    assert!(raw.contains("Change note"), "{raw}");
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi&_reason=+++");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert!(raw.contains("a reason is required"), "the note's error is drawn: {raw}");
    assert!(ledger.invoked_actions().is_empty(), "a submit without the required note never invokes");

    let body = format!("_csrf=csrf&_form={form_id}&note=hi&_reason=+fix+typo+");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].reason.as_deref(), Some("fix typo"), "the trimmed note is the call's reason");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the note never enters the input");

    cleanup_user(&pool, &user).await;
}

/// A panel form drawing no change note refuses a posted `_reason` as an unexpected field, and
/// the provider is never invoked.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_without_a_change_note_refuses_a_posted_reason() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-no-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let actions = vec![action_decl("grant", ActionPoint::PanelForm("funds".to_string()), true)];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
    let spec = reason_spec(controlplane::ReasonReq::None);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(!raw.contains(r#"name="_reason""#), "no change note is drawn: {raw}");
    let body = format!("_csrf=csrf&_form={}&note=hi&_reason=sneaked", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("unexpected field"), "{raw}");
    assert!(ledger.invoked_actions().is_empty(), "a refused body never invokes");

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form` with an optional change note draws it as `_reason`, submits without
/// one, and sends a given one as `InvokeCall::reason`.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_optional_reason_is_sent_when_given() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let spec = reason_spec(controlplane::ReasonReq::Optional);
    let row = ActionPoint::RowAction("player".to_string());
    let adjust = ActionDecl { then: Then::Form(spec), ..action_decl("adjust", row, true) };
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let open = "/admin/_action/ledger/adjust?entity=player:p-1";

    let (status, raw) = portal_get(&engine, &st, &cookie, open).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<input name="_reason" class="input""#), "the change note is drawn: {raw}");
    assert!(!raw.contains(r#"autocomplete="off" required"#), "an optional note is not required: {raw}");
    let body = format!("_csrf=csrf&_form={}&note=hi", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let (_, raw) = portal_get(&engine, &st, &cookie, open).await;
    let body = format!("_csrf=csrf&_form={}&note=hi&_reason=player+asked", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "both submits invoke: {calls:?}");
    assert_eq!(calls[0].reason, None, "no note, no reason");
    assert_eq!(calls[1].reason.as_deref(), Some("player asked"), "the note is the call's reason");

    cleanup_user(&pool, &user).await;
}

/// `LocalFace::invoke` refuses an action on a contribution declaring `readonly` before its
/// provider runs, as it refuses one of a module that does not write, and refuses a link as
/// invalid; another action of the same module reaches the provider.
#[tokio::test]
async fn the_local_face_refuses_a_write_on_a_readonly_contribution() {
    use controlplane::ControlPlane as _;
    let saves = ContributionDecl { readonly: Some("inspection only".to_string()), ..player_tab("saves", "saves") };
    let link = controlplane::Link::Page {
        module: "storage".to_string(),
        page: "saves".to_string(),
        params: BTreeMap::new(),
    };
    let actions = vec![
        action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true),
        action_decl("kick", ActionPoint::RowAction("player".to_string()), true),
        ActionDecl { then: Then::Link(link), ..action_decl("open", ActionPoint::PanelTool("saves".to_string()), true) },
    ];
    let storage = Recording::new(module("storage", vec![saves], actions, true), &[]);
    let face = controlplane::LocalFace::new(vec![storage.clone() as Arc<dyn controlplane::Provider>]);
    let call = |action: &str| InvokeCall {
        module: "storage".to_string(),
        action: action.to_string(),
        entity: None,
        input: BTreeMap::new(),
        expected_revision: None,
        reason: None,
        operator: "ops".to_string(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    let refused = face.invoke(call("wipe")).await.expect_err("a read-only contribution's action is refused");
    assert_eq!(refused.status, opsapi::Status::Forbidden, "{refused}");
    assert!(refused.to_string().contains(r#"contribution "saves""#), "{refused}");
    let invalid = face.invoke(call("open")).await.expect_err("a link has no invoke");
    assert_eq!(invalid.status, opsapi::Status::Invalid, "{invalid}");
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 0);
    let _ = face.invoke(call("kick")).await;
    let off = "an action off the read-only contribution reaches the provider";
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 1, "{off}");
}

/// A search hit opens its one destination: an entity hit the entity's page, a page hit the
/// module page with its params.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_hit_opens_its_entity_or_its_page() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-search-link");
    let cookie = operator_cookie(&pool, &user).await;
    let decl = SearchDecl {
        kind: "player".to_string(),
        label: "Players".to_string(),
        icon: "user".to_string(),
        deadline_ms: 0,
    };
    let manifest = Manifest { search: vec![decl], ..module("players", Vec::new(), Vec::new(), false) };
    let recording = Recording::new(manifest, &[]);
    let hit = |title: &str, link: Link| SearchHit { link, title: title.to_string(), subtitle: String::new(), badge: None };
    let params = BTreeMap::from([("state".to_string(), "open".to_string())]);
    recording.hits(vec![
        hit("Anna", Link::Entity(EntityRef { kind: "player".to_string(), id: "p-1".to_string() })),
        hit("Open tickets", Link::Page { module: "support".to_string(), page: "queue".to_string(), params }),
    ]);
    let engine = Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_search?q=ann").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"href="&#x2f;admin&#x2f;e&#x2f;player&#x2f;p-1""#), "the entity hit opens the entity: {raw}");
    let page = r#"href="&#x2f;admin&#x2f;p&#x2f;support&#x2f;queue?state=open""#;
    assert!(raw.contains(page), "the page hit opens the page: {raw}");
    assert_eq!(raw.matches(r#"<a class="palette-item"#).count(), 2, "{raw}");

    cleanup_user(&pool, &user).await;
}

/// A provider whose `support/list` panel is a table with a Region Select over eu and us.
async fn region_select_engine() -> Arc<Engine> {
    let page = controlplane::PageDecl {
        id: "queue".to_string(),
        title: "Queue".to_string(),
        subtitle: String::new(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: controlplane::Layout::Stack(vec!["list".to_string()]),
        params: vec!["region".to_string()],
    };
    let list = contribution("list", Point::Page("queue".to_string()), Role::Viewer);
    let manifest = Manifest { pages: vec![page], ..module("support", vec![list], Vec::new(), false) };
    let mut table = players_table(vec![table_row(None, "Anna")]);
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Select(vec!["eu".to_string(), "us".to_string()]);
        t.filters = vec![controlplane::FilterDef { key: "region".to_string(), label: "Region".to_string(), kind }];
    }
    let recording = Recording::new(manifest, &[("list", answer(table))]);
    Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await)
}

/// A Select filter's current value outside its declared options (a stale bookmark) is drawn
/// as a selected option of its own, so the select does not read "all" over a filtered table.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_filter_draws_an_undeclared_current_value_selected() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-select-undeclared");
    let cookie = operator_cookie(&pool, &user).await;
    let engine = region_select_engine().await;

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=apac").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = r#"<option value="">Region: all</option><option>eu</option><option>us</option><option selected>apac</option>"#;
    assert!(raw.contains(drawn), "the undeclared current value is the one selected option: {raw}");
    assert!(!raw.contains("<option selected>eu") && !raw.contains("<option selected>us"), "{raw}");

    cleanup_user(&pool, &user).await;
}

/// An empty Select filter value (its "all" option) narrows nothing, so the select draws its
/// "all" placeholder with no option selected and no extra option.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_filter_reads_empty_as_no_filter() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-select-empty");
    let cookie = operator_cookie(&pool, &user).await;
    let engine = region_select_engine().await;

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = r#"<option value="">Region: all</option><option>eu</option><option>us</option></select>"#;
    assert!(raw.contains(drawn), "an empty value draws the declared options only, none selected: {raw}");

    cleanup_user(&pool, &user).await;
}

/// The `list` panel of page `queue`, declaring `owner` and `region`, answering `table` with
/// an `owner` Text filter.
async fn owner_text_engine(mut table: Primitive) -> Arc<Engine> {
    let page = controlplane::PageDecl {
        id: "queue".to_string(),
        title: "Queue".to_string(),
        subtitle: String::new(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: controlplane::Layout::Stack(vec!["list".to_string()]),
        params: vec!["owner".to_string(), "region".to_string()],
    };
    let list = contribution("list", Point::Page("queue".to_string()), Role::Viewer);
    let manifest = Manifest { pages: vec![page], ..module("support", vec![list], Vec::new(), false) };
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Text;
        t.filters = vec![controlplane::FilterDef { key: "owner".to_string(), label: "Owner".to_string(), kind }];
    }
    let recording = Recording::new(manifest, &[("list", answer(table))]);
    Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await)
}

/// A Text filter draws an input named by its key, holding the current value, in a form that
/// submits to the panel URL without that key or the cursor and with the other keys. An empty
/// table keeps the input, so a filter that matched nothing can be changed or cleared.
#[tokio::test(flavor = "multi_thread")]
async fn a_text_filter_draws_an_input_bound_to_the_panel_url() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-text-filter");
    let cookie = operator_cookie(&pool, &user).await;
    let form = r#"<form class="input-icon" hx-get="&#x2f;admin&#x2f;_panel&#x2f;support&#x2f;list?region=eu" hx-target="closest .slot" hx-swap="outerHTML">"#;
    let input = |value: &str| {
        format!(r#"<input class="input" name="owner" style="width:160px" placeholder="Owner" aria-label="Owner" value="{value}">"#)
    };

    for (rows, state) in [(vec![table_row(None, "Anna")], "ok"), (Vec::new(), "empty")] {
        let engine = owner_text_engine(players_table(rows)).await;
        let uri = "/admin/_panel/support/list?region=eu&owner=anna&cursor=c";
        let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
        assert_eq!(status, StatusCode::OK, "{raw}");
        assert!(raw.contains(&format!(r#"data-state="{state}""#)), "{state}: {raw}");
        assert!(raw.contains(form), "{state}: the form submits to the panel URL minus owner and cursor: {raw}");
        assert!(raw.contains(&input("anna")), "{state}: the input holds the current value: {raw}");
        assert!(!raw.contains("filter-chip\">Owner"), "{state}: no inert chip: {raw}");
        let narrowed = raw.contains("No matching rows");
        assert_eq!(narrowed, state == "empty", "{state}: an empty filtered table says so: {raw}");

        let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=eu&owner=").await;
        assert_eq!(status, StatusCode::OK, "{raw}");
        assert!(raw.contains(form) && raw.contains(&input("")), "{state}: an empty value is no filter: {raw}");
    }

    cleanup_user(&pool, &user).await;
}

/// A page passes to its panels, and the panel route to its provider, only the URL keys a
/// page placing the contribution declares in `PageDecl::params`; an undeclared key is
/// dropped while the portal's own keys keep their typed fields. An empty or `any` value of a
/// declared key narrows nothing, so it reaches neither the provider nor the panel's URLs.
#[tokio::test(flavor = "multi_thread")]
async fn only_declared_page_params_reach_the_panel_query() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-page-params");
    let cookie = operator_cookie(&pool, &user).await;
    let page = controlplane::PageDecl {
        id: "queue".to_string(),
        title: "Queue".to_string(),
        subtitle: String::new(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: controlplane::Layout::Stack(vec!["list".to_string()]),
        params: vec!["region".to_string(), "tier".to_string()],
    };
    let ops = controlplane::PageDecl {
        id: "ops".to_string(),
        title: "Ops".to_string(),
        subtitle: String::new(),
        head_actions: Vec::new(),
        tiles: vec!["load".to_string()],
        layout: controlplane::Layout::Stack(Vec::new()),
        params: vec!["shard".to_string()],
    };
    let list = contribution("list", Point::Page("queue".to_string()), Role::Viewer);
    let load = contribution("load", Point::DashboardTile, Role::Viewer);
    let manifest = Manifest { pages: vec![page, ops], ..module("support", vec![list, load], Vec::new(), false) };
    let mut table = players_table(vec![table_row(None, "Anna")]);
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Select(vec!["eu".to_string(), "us".to_string()]);
        let tier = controlplane::FilterKind::Enum(vec!["gold".to_string()]);
        t.filters = vec![
            controlplane::FilterDef { key: "region".to_string(), label: "Region".to_string(), kind },
            controlplane::FilterDef { key: "tier".to_string(), label: "Tier".to_string(), kind: tier },
        ];
    }
    let tiles = Primitive::KpiTiles(vec![kpi_tile(vec![1.0], None)]);
    let recording = Recording::new(manifest, &[("list", answer(table)), ("load", answer(tiles))]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) =
        portal_get(&engine, &st, &cookie, "/admin/p/support/queue?region=eu&undeclared=x&q=ann").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains("region=eu"), "the declared key reaches the page's slots: {raw}");
    assert!(raw.contains("q=ann"), "the search key reaches the page's slots: {raw}");
    assert!(!raw.contains("undeclared"), "an undeclared key reaches no slot: {raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/p/support/queue?shard=s1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let list_slot = r#"hx-get="&#x2f;admin&#x2f;_panel&#x2f;support&#x2f;list""#;
    assert!(raw.contains(list_slot), "the list slot carries no other page's key: {raw}");
    assert!(!raw.contains("shard"), "another page's key reaches no slot of this page: {raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/p/support/ops?shard=s1&region=eu").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let tile_slot = r#"hx-get="&#x2f;admin&#x2f;_panel&#x2f;support&#x2f;load?shard=s1""#;
    assert!(raw.contains(tile_slot), "a tile slot gets its page's keys: {raw}");
    assert!(!raw.contains("region"), "a tile slot gets no other page's keys: {raw}");

    let uri = "/admin/_panel/support/list?region=eu&tier=&undeclared=x&shard=s1&q=ann&state=open&cursor=c&before=b";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the panel reaches its provider");
    let declared = BTreeMap::from([("region".to_string(), "eu".to_string())]);
    assert_eq!(req.params, declared, "only the declared keys with a narrowing value reach PanelQuery.params");
    assert_eq!(req.search.as_deref(), Some("ann"));
    assert_eq!(req.queue_state.as_deref(), Some("open"));
    assert_eq!(req.cursor.as_deref(), Some("c"));
    assert_eq!(req.before.as_deref(), Some("b"));
    assert!(!raw.contains("undeclared"), "an undeclared key stays out of the panel's URLs: {raw}");
    assert!(!raw.contains("tier="), "an empty value stays out of the panel's URLs: {raw}");
    assert!(raw.contains(r#"<select class="select""#), "a Select filter draws a select: {raw}");
    assert!(raw.contains("<option selected>eu</option><option>us</option>"), "{raw}");
    assert!(raw.contains("Tier: <b>any</b>"), "a blank filter value narrows nothing: {raw}");
    assert!(raw.contains("q=ann") && raw.contains("state=open"), "the panel's own links keep its typed keys: {raw}");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=any&tier=any").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the panel reaches its provider");
    let any = BTreeMap::from([("region".to_string(), "any".to_string()), ("tier".to_string(), "any".to_string())]);
    assert_eq!(req.params, any, "\"any\" is a real value and reaches the provider");
    assert!(raw.contains("region=any") && raw.contains("tier=any"), "an any value stays in the panel's URLs: {raw}");
    assert!(raw.contains("<option>eu</option><option>us</option><option selected>any</option>"), "any is the selected option: {raw}");
    assert!(raw.contains("Tier: <b>any</b>"), "the chip shows the any value: {raw}");

    let uri = "/admin/_panel/support/load?shard=s1&region=eu&range=7d";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tile reaches its provider");
    assert_eq!(req.contribution, "load");
    let shard = BTreeMap::from([("shard".to_string(), "s1".to_string())]);
    assert_eq!(req.params, shard, "a tile gets its own page's keys and not another page's");
    assert_eq!(req.range, Some(controlplane::TimeRange::D7), "the range reaches the typed field");

    cleanup_user(&pool, &user).await;
}

/// An entity tab sits on no page, so the keys its `Point::EntityTab::params` declare are the
/// only ones its panel route forwards; another tab's declared key does not reach it.
#[tokio::test(flavor = "multi_thread")]
async fn only_an_entity_tabs_declared_params_reach_its_panel_query() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-params");
    let cookie = operator_cookie(&pool, &user).await;
    let tab = |id: &str, params: &[&str]| {
        let (kind, tab, tab_label) = ("player".to_string(), id.to_string(), id.to_string());
        let params = params.iter().map(|k| k.to_string()).collect();
        contribution(id, Point::EntityTab { kind, tab, tab_label, columns: 1, params }, Role::Viewer)
    };
    let contributions = vec![tab("items", &["owner"]), tab("plain", &[])];
    let manifest = module("inventory", contributions, Vec::new(), false);
    let table = || answer(players_table(vec![table_row(None, "Anna")]));
    let recording = Recording::new(manifest, &[("items", table()), ("plain", table())]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let uri = "/admin/_panel/inventory/items?entity=player%3Ap1&owner=c1&type=sword&q=ann";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "items");
    let owner = BTreeMap::from([("owner".to_string(), "c1".to_string())]);
    assert_eq!(req.params, owner, "the tab's declared key reaches PanelQuery.params, an undeclared one does not");
    assert_eq!(req.search.as_deref(), Some("ann"), "the typed keys keep their fields");
    assert!(!raw.contains("sword"), "an undeclared key stays out of the panel's URLs: {raw}");

    let uri = "/admin/_panel/inventory/plain?entity=player%3Ap1&owner=c1";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "plain");
    assert!(req.params.is_empty(), "another tab's declared key does not reach this tab: {:?}", req.params);

    cleanup_user(&pool, &user).await;
}

/// A `Link::EntityTab` URL's params reach the selected tab's panel URL when the tab declares
/// them, and that URL's panel gets them as `PanelQuery.params`; an undeclared key, and another
/// tab's declared key, reach no panel URL.
#[tokio::test(flavor = "multi_thread")]
async fn an_entity_pages_query_reaches_the_selected_tabs_panel_through_its_declared_params() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-link");
    let cookie = operator_cookie(&pool, &user).await;
    let tab = |id: &str, params: &[&str]| {
        let (kind, tab, tab_label) = ("player".to_string(), id.to_string(), id.to_string());
        let params = params.iter().map(|k| k.to_string()).collect();
        contribution(id, Point::EntityTab { kind, tab, tab_label, columns: 1, params }, Role::Viewer)
    };
    let kind = EntityKindDecl { kind: "player".to_string(), label: "Player".to_string(), icon: String::new() };
    let manifest = Manifest {
        entity_kinds: vec![kind],
        ..module("players", vec![tab("items", &["owner"]), tab("notes", &["note"])], Vec::new(), false)
    };
    let table = || answer(players_table(vec![table_row(None, "Anna")]));
    let recording = Recording::new(manifest, &[("items", table()), ("notes", table())]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let mut params = BTreeMap::from([("owner".to_string(), "c1".to_string())]);
    params.insert("type".to_string(), "sword".to_string());
    params.insert("note".to_string(), "nzq".to_string());
    let entity = EntityRef { kind: "player".to_string(), id: "p-1".to_string() };
    let link = controlplane::Link::EntityTab { entity, tab: "items".to_string(), params };
    let uri = crate::render::link_url(&link);
    assert_eq!(uri, "/admin/e/player/p-1?tab=items&note=nzq&owner=c1&type=sword");
    let (status, raw) = portal_get(&engine, &st, &cookie, &uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let panel = "&#x2f;admin&#x2f;_panel&#x2f;players&#x2f;items?entity=player%3Ap-1&amp;owner=c1";
    assert!(raw.contains(panel), "the tab's declared key reaches its panel URL: {raw}");
    assert!(!raw.contains("sword") && !raw.contains("nzq"), "an undeclared key reaches no panel URL: {raw}");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/players/items?entity=player%3Ap-1&owner=c1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "items");
    assert_eq!(req.params, BTreeMap::from([("owner".to_string(), "c1".to_string())]));

    cleanup_user(&pool, &user).await;
}

// ---- claim and click-claim concurrency and windows -----------------------------------
//
// No test races a real clock: a window is crossed by setting `claimed_at` or `consumed_at`
// in the row, and an overlap is held open by a provider waiting on a `Notify`.

/// A provider whose invokes all answer `outcome`, recorded in order; a set `failure` is the
/// answer of the next invoke only, and a set `form` answers every panel. Setting `hold` holds
/// the next invoke only: it signals `entered` and waits on `release`, so competing requests
/// overlap structurally, while any later invoke answers at once and fails its assertion
/// instead of hanging.
struct Held {
    manifest: Manifest,
    outcome: Mutex<InvokeOutcome>,
    failure: Mutex<Option<opsapi::Error>>,
    form: Mutex<Option<Primitive>>,
    hold: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    invoked: Mutex<Vec<InvokeCall>>,
    prepared: Mutex<Result<Then, opsapi::Error>>,
    prepares: AtomicU32,
}

impl Held {
    /// `mark` is the message of every `Ok` outcome, which scopes the test's flash rows.
    fn new(manifest: Manifest, mark: &str) -> Arc<Held> {
        Arc::new(Held {
            manifest,
            outcome: Mutex::new(done(mark)),
            failure: Mutex::new(None),
            form: Mutex::new(None),
            hold: std::sync::atomic::AtomicBool::new(false),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            invoked: Mutex::new(Vec::new()),
            prepared: Mutex::new(Err(opsapi::Error::not_found("nothing prepared"))),
            prepares: AtomicU32::new(0),
        })
    }

    fn calls(&self) -> Vec<InvokeCall> {
        self.invoked.lock().unwrap().clone()
    }

    /// The `request_id` of the last invoke.
    fn last_request_id(&self) -> String {
        let calls = self.calls();
        calls.last().and_then(|c| c.request_id.clone()).expect("an invoke with a request id")
    }

    /// Waits until a held invoke has started; a guard, not a clock: the wait ends on the signal.
    async fn wait_entered(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.entered.notified())
            .await
            .expect("the first POST reaches the provider");
    }
}

fn done(message: &str) -> InvokeOutcome {
    InvokeOutcome::Ok { message: message.to_string(), reveal: None, redirect: None }
}

#[async_trait::async_trait]
impl controlplane::Provider for Held {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        match self.form.lock().unwrap().clone() {
            Some(form) => Ok(PanelBody::new(form)),
            None => Err(opsapi::Error::internal(format!("no panel {}", req.contribution))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.invoked.lock().unwrap().push(req);
        if self.hold.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        if let Some(error) = self.failure.lock().unwrap().take() {
            return Err(error);
        }
        Ok(self.outcome.lock().unwrap().clone())
    }

    async fn prepare(&self, _req: controlplane::PrepareCall) -> Result<Then, opsapi::Error> {
        self.prepares.fetch_add(1, Ordering::SeqCst);
        self.prepared.lock().unwrap().clone()
    }
}

/// A portal POST answered in full; `htmx` sends it as htmx does.
async fn portal_send(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
    htmx: bool,
) -> Response {
    let portal = crate::routes::Portal { st: st.clone(), engine: engine.clone() };
    let mut req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded");
    if htmx {
        req = req.header("hx-request", "true");
    }
    let req = req.body(Body::from(body.to_string())).unwrap();
    crate::routes::router(portal).oneshot(req).await.unwrap()
}

/// [`portal_send`] without htmx on a task of its own, so it can be held while others run.
fn spawn_post(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
) -> tokio::task::JoinHandle<Response> {
    let (engine, st) = (engine.clone(), st.clone());
    let (cookie, uri, body) = (cookie.to_string(), uri.to_string(), body.to_string());
    tokio::spawn(async move { portal_send(&engine, &st, &cookie, &uri, &body, false).await })
}

/// The flash rows whose message is `mark`.
async fn flashes(pool: &PgPool, mark: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM admin.reveals WHERE reveal::jsonb ->> 'message' = $1")
        .bind(mark)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Sends `post` and asserts the repeated-click answer: the neutral toast to htmx, else a
/// bare 303 with no flash, and no flash row of `mark` (the provider's `Ok` message) written.
/// The answer must come within 10 s, so a POST that waits on a held invoke fails, not hangs.
async fn assert_repeated(
    pool: &PgPool,
    mark: &str,
    post: impl std::future::Future<Output = Response>,
    htmx: bool,
    why: &str,
) {
    let before = flashes(pool, mark).await;
    let resp = tokio::time::timeout(Duration::from_secs(10), post)
        .await
        .unwrap_or_else(|_| panic!("{why}: answered without waiting on the held invoke"));
    if htmx {
        assert_eq!(resp.status(), StatusCode::OK, "{why}");
        assert!(resp.headers().get("hx-redirect").is_none(), "{why}: no redirect");
        let raw = body_string(resp).await;
        assert!(raw.contains("Already submitted"), "{why}: {raw}");
    } else {
        assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{why}");
        let at = location_of(&resp);
        assert!(!at.contains("reveal="), "{why}: no flash is stashed: {at}");
    }
    assert_eq!(flashes(pool, mark).await, before, "{why}: no flash row is written");
}

/// The 303 of a completed invoke, carrying its flash.
fn assert_completed(resp: &Response, why: &str) {
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{why}");
    assert!(location_of(resp).contains("reveal="), "{why}: the answer carries its flash");
}

/// Sets `column` of form row `id` to `secs` seconds before Postgres `now()`.
async fn set_ago(pool: &PgPool, id: &str, column: &str, secs: i64) {
    let sql = format!("UPDATE admin.forms SET {column} = now() - make_interval(secs => $2) WHERE id = $1");
    sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).bind(secs as f64).execute(pool).await.unwrap();
}

async fn generation_of(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT generation FROM admin.forms WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A modal `Then::Form` row action of no fields.
fn modal_form(id: &str) -> ActionDecl {
    let point = ActionPoint::RowAction("player".to_string());
    ActionDecl { then: Then::Form(moded_spec(Vec::new())), ..action_decl(id, point, true) }
}

/// Two POSTs of one form instance invoke once: while the first holds the claim (its invoke
/// held open) the second gets the repeated answer, a toast to htmx and a bare 303 without a
/// flash otherwise, and so does a POST after completion (the tombstone). A claim abandoned
/// 31 s ago is taken over; one 1 s old still holds.
#[tokio::test(flavor = "multi_thread")]
async fn one_form_instance_posted_twice_invokes_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-form-claim");
    let cookie = operator_cookie(&pool, &user).await;
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form("adjust")], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let modal = "/admin/_action/ledger/adjust?entity=player:p-1";
    let post = "/admin/_action/ledger/adjust";

    let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    ledger.hold.store(true, Ordering::SeqCst);
    let first = spawn_post(&engine, &st, &cookie, post, &body);
    ledger.wait_entered().await;
    for htmx in [true, false] {
        let resp = portal_send(&engine, &st, &cookie, post, &body, htmx);
        assert_repeated(&pool, &user, resp, htmx, "a POST while the first holds the claim").await;
    }
    ledger.release.notify_one();
    assert_completed(&first.await.unwrap(), "the first POST");
    for htmx in [true, false] {
        let resp = portal_send(&engine, &st, &cookie, post, &body, htmx);
        assert_repeated(&pool, &user, resp, htmx, "a POST after completion").await;
    }
    assert_eq!(ledger.calls().len(), 1, "one form instance invokes once");

    let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
    let held = form_id_of(&raw);
    set_ago(&pool, &held, "claimed_at", 1).await;
    let held_body = format!("_csrf=csrf&_form={held}");
    let resp = portal_send(&engine, &st, &cookie, post, &held_body, false);
    assert_repeated(&pool, &user, resp, false, "a claim taken 1 s ago").await;
    assert_eq!(ledger.calls().len(), 1, "a claim taken 1 s ago still holds");
    set_ago(&pool, &held, "claimed_at", 31).await;
    let resp = portal_send(&engine, &st, &cookie, post, &held_body, false).await;
    assert_completed(&resp, "a claim taken 31 s ago");
    assert_eq!(ledger.calls().len(), 2, "a claim abandoned 31 s ago is taken over");

    cleanup_user(&pool, &user).await;
}

/// A `multi` prepared `Then::Confirm` table-row action of no reason.
fn multi_confirm(id: &str) -> ActionDecl {
    let point = ActionPoint::TableRow("locks".to_string());
    ActionDecl { multi: true, prepare: true, then: Then::Confirm(confirm_spec(None)), ..action_decl(id, point, true) }
}

/// The modal URL of `ledger/<action>` opened on `items`.
fn items_url(action: &str, items: &[&str]) -> String {
    let query: Vec<String> = items.iter().map(|i| format!("items={i}")).collect();
    format!("/admin/_action/ledger/{action}?{}", query.join("&"))
}

/// A `multi` modal stores the set it was opened on, repeats dropped; a POST naming an item set
/// of its own is refused before the provider, and the submit invokes on exactly the stored set.
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_submit_invokes_on_the_stored_set_and_never_the_posted_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-set");
    let cookie = operator_cookie(&pool, &user).await;
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![multi_confirm("unlock")], true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let post = "/admin/_action/ledger/unlock";

    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &["l-1", "l-2", "l-1"])).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    for extra in ["items=l-9", "_item=l-9"] {
        let body = format!("_csrf=csrf&_form={form_id}&{extra}");
        let (status, raw) = portal_post(&engine, &st, &cookie, post, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}: {raw}");
        assert!(ledger.calls().is_empty(), "{extra}: never reaches the provider");
    }
    let resp = portal_send(&engine, &st, &cookie, post, &format!("_csrf=csrf&_form={form_id}"), false).await;
    assert_completed(&resp, "the confirmed set");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].items, vec!["l-1".to_string(), "l-2".to_string()], "the stored set, repeats dropped");
    assert_eq!(calls[0].item, None, "a set carries no single item");

    cleanup_user(&pool, &user).await;
}

/// A `multi` modal opened on an empty item or more than `MAX_SELECTED` distinct items is a 400
/// before `prepare`; repeats are dropped before the cap, so a set at the cap opens.
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_modal_refuses_an_empty_or_over_cap_set_before_the_provider() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-cap");
    let cookie = operator_cookie(&pool, &user).await;
    let unlock = ActionDecl { prepare: true, ..multi_confirm("unlock") };
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![unlock], true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let ids: Vec<String> = (0..=controlplane::MAX_SELECTED).map(|i| format!("l-{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();

    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &[""])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an empty item: {raw}");
    assert!(raw.contains("an item is empty"), "the portal refuses the set itself: {raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &ids)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "MAX_SELECTED + 1 items: {raw}");
    assert!(raw.contains("select at most"), "the portal refuses the set itself: {raw}");
    assert_eq!(ledger.prepares.load(Ordering::SeqCst), 0, "a refused set never reaches the provider");
    assert!(crate::engine::actions::item_set(Vec::new()).is_err(), "an empty set is refused");

    let mut at_cap = ids[..controlplane::MAX_SELECTED].to_vec();
    at_cap.push(ids[0]);
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &at_cap)).await;
    assert_eq!(status, StatusCode::OK, "MAX_SELECTED items and a repeat: {raw}");
    assert_eq!(ledger.prepares.load(Ordering::SeqCst), 1, "a set at the cap is prepared");
    assert!(ledger.calls().is_empty());

    cleanup_user(&pool, &user).await;
}

/// An item set is refused on an action that is not `multi`: at modal open (400, no
/// `prepare`), and at submit when the action stopped being `multi` after the modal opened
/// (400, no invoke).
#[tokio::test(flavor = "multi_thread")]
async fn an_item_set_on_a_non_multi_action_is_a_400_without_a_provider_call() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-admit");
    let cookie = operator_cookie(&pool, &user).await;
    let single = || ActionDecl { multi: false, prepare: true, ..multi_confirm("unlock") };
    let plain = Held::new(player_owner(module("ledger", Vec::new(), vec![single()], true)), &user);
    *plain.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let plain_engine = Arc::new(sourced(vec![plain.clone() as Arc<dyn controlplane::Provider>]).await);
    let multi = Held::new(player_owner(module("ledger", Vec::new(), vec![multi_confirm("unlock")], true)), &user);
    *multi.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let multi_engine = Arc::new(sourced(vec![multi.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&plain_engine, &st, &cookie, &items_url("unlock", &["l-1"])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("does not run on selected rows"), "the portal refuses the open: {raw}");
    assert_eq!(plain.prepares.load(Ordering::SeqCst), 0, "a refused open never prepares");

    let (status, raw) = portal_get(&multi_engine, &st, &cookie, &items_url("unlock", &["l-1", "l-2"])).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let (status, raw) = portal_post(&plain_engine, &st, &cookie, "/admin/_action/ledger/unlock", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("does not run on selected rows"), "the portal refuses the submit: {raw}");
    assert!(plain.calls().is_empty() && multi.calls().is_empty(), "a refused submit never invokes");

    cleanup_user(&pool, &user).await;
}

/// A `multi` action that is not a valid one (a `Then::Confirm` off a table row, one without
/// `prepare`, a `Then::Form` with modes) answers 503 at modal open, and so does a prepared form
/// with modes on a set; a `multi` `Then::Invoke` opens no modal at all (400). A modal opened
/// while the action was valid is refused at submit once it is not. None invokes the provider.
#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_multi_decl_opens_no_modal() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-decl");
    let cookie = operator_cookie(&pool, &user).await;
    let row = ActionPoint::RowAction("player".to_string());
    let off_table = ActionDecl { point: row, ..multi_confirm("wipe") };
    let invoke = ActionDecl { then: Then::Invoke, ..multi_confirm("unlock") };
    let unprepared = ActionDecl { prepare: false, ..multi_confirm("bare") };
    let moded = ActionDecl { then: Then::Form(moded_spec(vec![form_mode("tag", "Tag")])), ..multi_confirm("tag") };
    let actions = vec![off_table, invoke, unprepared, moded];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions, true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("wipe", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &["l-1"])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("has no modal"), "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("bare", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("not prepare"), "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("tag", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("has modes"), "{raw}");
    assert_eq!(ledger.prepares.load(Ordering::SeqCst), 0, "an invalid decl never prepares");
    assert!(ledger.calls().is_empty());

    let pick = ActionDecl { then: Then::Form(moded_spec(Vec::new())), ..multi_confirm("pick") };
    let picked = Held::new(player_owner(module("ledger", Vec::new(), vec![pick], true)), &user);
    *picked.prepared.lock().unwrap() = Ok(Then::Form(moded_spec(vec![form_mode("pick", "Pick")])));
    let picked_engine = Arc::new(sourced(vec![picked.clone() as Arc<dyn controlplane::Provider>]).await);
    let (status, raw) = portal_get(&picked_engine, &st, &cookie, &items_url("pick", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("prepared a form with modes for selected rows"), "{raw}");

    let valid = Held::new(player_owner(module("ledger", Vec::new(), vec![multi_confirm("bare")], true)), &user);
    *valid.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let valid_engine = Arc::new(sourced(vec![valid.clone() as Arc<dyn controlplane::Provider>]).await);
    let (status, raw) = portal_get(&valid_engine, &st, &cookie, &items_url("bare", &["l-1", "l-2"])).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/bare", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("does not run on selected rows"), "the portal refuses the submit: {raw}");
    assert!(ledger.calls().is_empty() && picked.calls().is_empty() && valid.calls().is_empty());

    cleanup_user(&pool, &user).await;
}

/// The `admin.action` detail of the actor's one `action` row.
async fn action_detail(pool: &PgPool, actor: &str, action: &str) -> String {
    sqlx::query_scalar(
        "SELECT payload->>'detail' FROM asyncevents.events
         WHERE topic = 'admin.action' AND payload->>'actor' = $1 AND payload->>'action' = $2",
    )
    .bind(actor)
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A confirmed `multi` submit writes one `admin.action` whose detail counts the set and
/// carries the Ok message; a single-item submit still records only `ok`.
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_invoke_records_one_audit_row_with_the_count_and_message() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-audit");
    let cookie = operator_cookie(&pool, &user).await;
    let single = ActionDecl { multi: false, ..multi_confirm("wipe") };
    let actions = vec![multi_confirm("unlock"), single];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions, true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (_, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &["l-1", "l-2"])).await;
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/unlock", &body, false).await;
    assert_completed(&resp, "the multi submit");
    assert_eq!(action_rows(&pool, "actor", &user, "ledger.unlock").await, 1, "one admin.action per submit");
    assert_eq!(action_detail(&pool, &user, "ledger.unlock").await, format!("2 items: ok: {user}"));

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/wipe?item=l-1").await;
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/wipe", &body, false).await;
    assert_completed(&resp, "the single submit");
    assert_eq!(action_detail(&pool, &user, "ledger.wipe").await, "ok");

    cleanup_user(&pool, &user).await;
}

/// A release by a claim that was taken over matches only its own `claimed_at`: it leaves
/// the new claim held and unconsumed, and the new holder's release still ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_release_after_a_takeover_leaves_the_new_claim() {
    use crate::engine::{actions, forms};
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let who = actions::Claimant {
        login: uniq("t-late-release"),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let id = actions::click_row_id(&who, None, None);
    forms::upsert_click(&pool, &id, &who, None, None).await.unwrap();
    forms::claim_click(&pool, &id, &who).await.unwrap().expect("a free row is claimed");
    // The first claim as its holder saw it, taken 31 s ago and so open to a takeover.
    set_ago(&pool, &id, "claimed_at", 31).await;
    let late = forms::lookup(&pool, &id).await.unwrap().0.expect("the row");
    let taken = forms::claim_click(&pool, &id, &who).await.unwrap().expect("an abandoned claim is taken over");
    assert_ne!(taken.claimed_at, late.claimed_at);
    let state = || async {
        sqlx::query_as::<_, (Option<i64>, bool)>(
            "SELECT (extract(epoch FROM claimed_at) * 1000000)::bigint, consumed_at IS NOT NULL \
             FROM admin.forms WHERE id = $1",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    forms::settle(&pool, &late, false).await;
    assert_eq!(state().await, (taken.claimed_at, false), "a late release leaves the takeover held");
    forms::settle(&pool, &late, true).await;
    assert_eq!(state().await, (taken.claimed_at, false), "a late consume leaves the takeover unconsumed");
    forms::settle(&pool, &taken, false).await;
    assert_eq!(state().await, (None, false), "the holder's own release ends the claim");

    let _ = sqlx::query("DELETE FROM admin.forms WHERE id = $1").bind(&id).execute(&pool).await;
}

/// The token-less click claim: a burst on one button invokes once and the rest get the
/// repeated answer. Past the 5 s repeat window the next click invokes as the next
/// `generation` with a new `request_id`; the retry of a released claim keeps its
/// `request_id`; an expired row invokes rather than refusing; a deleted row's next click
/// has a `request_id` no earlier click had.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_claim_invokes_once_per_burst_and_keys_its_request_id() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-click-claim");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("player".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), kick, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (post, body) = ("/admin/_action/ledger/kick", "_csrf=csrf&_entity=player:p-1");
    let who = crate::engine::actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let id = crate::engine::actions::click_row_id(&who, Some(&player_ref("p-1")), None);

    ledger.hold.store(true, Ordering::SeqCst);
    let first = spawn_post(&engine, &st, &cookie, post, body);
    ledger.wait_entered().await;
    for htmx in [true, false] {
        let resp = portal_send(&engine, &st, &cookie, post, body, htmx);
        assert_repeated(&pool, &user, resp, htmx, "a click while the first holds the claim").await;
    }
    ledger.release.notify_one();
    assert_completed(&first.await.unwrap(), "the first click");
    assert_eq!(ledger.calls().len(), 1, "a burst on one button invokes once");
    let (first_id, first_generation) = (ledger.last_request_id(), generation_of(&pool, &id).await);

    set_ago(&pool, &id, "consumed_at", 6).await;
    assert_completed(&portal_send(&engine, &st, &cookie, post, body, false).await, "a click past 5 s");
    assert_eq!(ledger.calls().len(), 2, "a click past the repeat window invokes again");
    assert_eq!(generation_of(&pool, &id).await, first_generation + 1, "as the next generation");
    let again_id = ledger.last_request_id();
    assert_ne!(again_id, first_id, "a deliberate repeat has a new request id");

    let refused = BTreeMap::from([("why".to_string(), "refused".to_string())]);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::FieldErrors(refused);
    set_ago(&pool, &id, "consumed_at", 6).await;
    let resp = portal_send(&engine, &st, &cookie, post, body, true).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "field errors release the claim");
    let released_id = ledger.last_request_id();
    assert_ne!(released_id, again_id, "a click past the window is the next generation");
    let resp = portal_send(&engine, &st, &cookie, post, body, true).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(ledger.calls().len(), 4, "the retry of a released claim invokes");
    assert_eq!(ledger.last_request_id(), released_id, "the retry of a released claim keeps its request id");

    *ledger.outcome.lock().unwrap() = done(&user);
    sqlx::query("UPDATE admin.forms SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert_completed(&portal_send(&engine, &st, &cookie, post, body, false).await, "a click on an expired row");
    assert_eq!(ledger.calls().len(), 5, "a click on an expired row invokes");

    let earlier: Vec<String> = ledger.calls().iter().filter_map(|c| c.request_id.clone()).collect();
    sqlx::query("DELETE FROM admin.forms WHERE id = $1").bind(&id).execute(&pool).await.unwrap();
    assert_completed(&portal_send(&engine, &st, &cookie, post, body, false).await, "a click on a deleted row");
    assert_eq!(ledger.calls().len(), 6, "a click on a deleted row invokes");
    let fresh = ledger.last_request_id();
    assert!(!earlier.contains(&fresh), "a re-inserted row's request id is new: {fresh} in {earlier:?}");

    cleanup_user(&pool, &user).await;
}

/// Makes every claim of form row `id` find no row while the row stays free: the trigger
/// `name` skips the claim's UPDATE and counts it in the `generation` of the row `counter`.
/// The stall lasts until the returned guard drops, a panic's unwind included.
async fn stall_claims(pool: &PgPool, name: &str, id: &str, counter: &str) -> Stall {
    assert!(!id.contains('\'') && !counter.contains('\''), "the ids are quoted into the trigger");
    let function = format!(
        "CREATE FUNCTION admin.\"{name}\"() RETURNS trigger LANGUAGE plpgsql AS $f$ \
         BEGIN UPDATE admin.forms SET generation = generation + 1 WHERE id = TG_ARGV[0]; RETURN NULL; END $f$"
    );
    let trigger = format!(
        "CREATE TRIGGER \"{name}\" BEFORE UPDATE ON admin.forms FOR EACH ROW \
         WHEN (OLD.id = '{id}' AND NEW.claimed_at IS DISTINCT FROM OLD.claimed_at) \
         EXECUTE FUNCTION admin.\"{name}\"('{counter}')"
    );
    sqlx::query(sqlx::AssertSqlSafe(function)).execute(pool).await.unwrap();
    let stall = Stall { pool: pool.clone(), name: name.to_string(), table: "admin.forms" };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    stall
}

/// A trigger on `table` and its function `admin."<name>"`, installed by [`stall_claims`] or
/// [`refuse_audit`], dropped with the guard. The drop blocks in place, so it needs the
/// multi-thread runtime every claim test runs on.
struct Stall {
    pool: PgPool,
    name: String,
    table: &'static str,
}

impl Drop for Stall {
    fn drop(&mut self) {
        let (name, table) = (&self.name, self.table);
        let trigger = format!("DROP TRIGGER IF EXISTS \"{name}\" ON {table}");
        let function = format!("DROP FUNCTION IF EXISTS admin.\"{name}\"()");
        let pool = self.pool.clone();
        let dropped = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                for sql in [trigger, function] {
                    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
                }
                Ok::<(), sqlx::Error>(())
            })
        });
        if let Err(err) = dropped {
            if !std::thread::panicking() {
                panic!("unstall {name}: {err}");
            }
        }
    }
}

/// A claim whose `Retry` fails again answers repeated-click without a third attempt, on the
/// form path and the click path: the row stays free, so the classify reads `Retry`, while a
/// trigger skips (and counts) every claim of it; the provider is never called.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_that_fails_again_answers_repeated_without_a_third_attempt() {
    use crate::engine::{actions, forms};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-retry-again");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = action_decl("kick", ActionPoint::RowAction("player".to_string()), true);
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form("adjust"), kick], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let tally = actions::Claimant { login: user.clone(), module: "ledger".to_string(), action: "tally".to_string() };
    let claimant = |action: &str| actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: action.to_string(),
    };

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    let form_id = form_id_of(&raw);
    let entity = player_ref("p-1");
    let click_id = actions::click_row_id(&claimant("kick"), Some(&entity), None);
    let paths = [
        ("adjust", form_id.clone(), format!("_csrf=csrf&_form={form_id}"), "the form path"),
        ("kick", click_id, "_csrf=csrf&_entity=player:p-1".to_string(), "the click path"),
    ];
    for (action, id, body, why) in paths {
        let counter = actions::click_row_id(&tally, None, Some(action));
        forms::upsert_click(&pool, &counter, &tally, None, Some(action)).await.unwrap();
        let stall = stall_claims(&pool, &uniq("t-stall"), &id, &counter).await;
        let uri = format!("/admin/_action/ledger/{action}");
        assert_repeated(&pool, &user, portal_send(&engine, &st, &cookie, &uri, &body, true), true, why).await;
        drop(stall);
        assert_eq!(generation_of(&pool, &counter).await, 2, "{why}: one claim and one retry, no third");
    }
    assert!(ledger.calls().is_empty(), "a stalled claim never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A `_form` that is missing, expired, another login's or minted for another action is
/// refused with 400 before the provider runs; so is a computed `click:` row id posted as
/// `_form`, whether its click row is free, claimed or consumed. A fresh instance posted to
/// its own action still invokes.
#[tokio::test(flavor = "multi_thread")]
async fn a_form_id_classified_as_reject_is_a_400_with_no_call() {
    use crate::engine::{actions, forms};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let (user, other) = (uniq("t-form-reject"), uniq("t-form-reject-other"));
    let (cookie, other_cookie) = (operator_cookie(&pool, &user).await, operator_cookie(&pool, &other).await);
    let kick = action_decl("kick", ActionPoint::RowAction("player".to_string()), true);
    let actions_ = vec![modal_form("adjust"), modal_form("credit"), kick];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions_, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let modal = "/admin/_action/ledger/adjust?entity=player:p-1";

    let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
    let expired = form_id_of(&raw);
    sqlx::query("UPDATE admin.forms SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&expired)
        .execute(&pool)
        .await
        .unwrap();
    let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
    let fresh = form_id_of(&raw);
    let cases = [
        (cookie.as_str(), "adjust", uniq("f-missing"), "a missing form id"),
        (cookie.as_str(), "adjust", expired, "an expired form id"),
        (other_cookie.as_str(), "adjust", fresh.clone(), "another login's form id"),
        (cookie.as_str(), "credit", fresh.clone(), "a form id minted for another action"),
    ];
    for (cookie, action, id, why) in cases {
        let (uri, body) = (format!("/admin/_action/ledger/{action}"), format!("_csrf=csrf&_form={id}"));
        let (status, raw) = portal_post(&engine, &st, cookie, &uri, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {raw}");
    }

    let who = actions::Claimant { login: user.clone(), module: "ledger".to_string(), action: "kick".to_string() };
    let entity = player_ref("p-1");
    let click_id = actions::click_row_id(&who, Some(&entity), None);
    let as_form = format!("_csrf=csrf&_form={click_id}");
    forms::upsert_click(&pool, &click_id, &who, Some(&entity), None).await.unwrap();
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a free click row posted as a form: {raw}");
    let row = forms::claim_click(&pool, &click_id, &who).await.unwrap().expect("a free click row is claimed");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a claimed click row posted as a form: {raw}");
    forms::settle(&pool, &row, true).await;
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a consumed click row posted as a form: {raw}");
    assert!(ledger.calls().is_empty(), "a refused form id never reaches the provider");

    let body = format!("_csrf=csrf&_form={fresh}");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body, false).await;
    assert_completed(&resp, "the fresh instance on its own action");
    assert_eq!(ledger.calls().len(), 1, "the refusals left the fresh instance claimable");

    cleanup_user(&pool, &user).await;
    cleanup_user(&pool, &other).await;
}

/// The invoke of a form instance takes `item`, `expected_revision` and `entity` from the row,
/// and a readonly field its stored default over a posted value (its `request_id` is pinned by
/// `a_modal_form_s_request_id_is_its_instance_id_and_never_its_input`).
#[tokio::test(flavor = "multi_thread")]
async fn a_form_s_invoke_call_is_built_from_its_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-call-from-row");
    let cookie = operator_cookie(&pool, &user).await;
    let field = |key: &str, readonly: bool, default: Option<&str>| controlplane::Field {
        key: key.to_string(),
        label: key.to_string(),
        kind: controlplane::FieldKind::String,
        required: false,
        help: None,
        default: default.map(str::to_string),
        readonly,
        mono: false,
        placeholder: None,
    };
    let spec = controlplane::FormSpec {
        fields: vec![field("note", false, None), field("lock", true, Some("kept"))],
        revision: Some(7),
        ..moded_spec(Vec::new())
    };
    let point = ActionPoint::RowAction("player".to_string());
    let adjust = ActionDecl { then: Then::Form(spec), ..action_decl("adjust", point, true) };
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let modal = "/admin/_action/ledger/adjust?entity=player:p-1&item=slot-3";
    let (status, raw) = portal_get(&engine, &st, &cookie, modal).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi&lock=forged");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].item.as_deref(), Some("slot-3"), "the item is the row's");
    assert_eq!(calls[0].expected_revision, Some(7), "the expected revision is the stored spec's");
    assert_eq!(calls[0].entity, Some(player_ref("p-1")), "the entity is the row's");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string()), ("lock".to_string(), "kept".to_string())]);
    assert_eq!(calls[0].input, want, "a readonly field takes its stored default");

    cleanup_user(&pool, &user).await;
}

// ---- settle, re-renders, toasts and pre-invoke releases -------------------------------

/// Whether form row `id` is claimed and whether it is consumed.
async fn claim_state(pool: &PgPool, id: &str) -> (bool, bool) {
    sqlx::query_as("SELECT claimed_at IS NOT NULL, consumed_at IS NOT NULL FROM admin.forms WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Makes every `admin.action` append naming `actor` fail until the returned guard drops: the
/// trigger `name` on `asyncevents.events` raises for a payload naming `actor` and only then.
async fn refuse_audit(pool: &PgPool, name: &str, actor: &str) -> Stall {
    assert!(!actor.contains('\'') && !actor.contains('%'), "the actor is quoted into the trigger");
    let function = format!(
        "CREATE FUNCTION admin.\"{name}\"() RETURNS trigger LANGUAGE plpgsql AS $f$ \
         BEGIN RAISE EXCEPTION 'audit refused'; END $f$"
    );
    let trigger = format!(
        "CREATE TRIGGER \"{name}\" BEFORE INSERT ON asyncevents.events FOR EACH ROW \
         WHEN (NEW.payload::text LIKE '%{actor}%') EXECUTE FUNCTION admin.\"{name}\"()"
    );
    sqlx::query(sqlx::AssertSqlSafe(function)).execute(pool).await.unwrap();
    let refusal = Stall { pool: pool.clone(), name: name.to_string(), table: "asyncevents.events" };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    refusal
}

/// `raw` with the HTML escapes the portal's templates write undone.
fn unescape(raw: &str) -> String {
    raw.replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&#x2f;", "/")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The value of attribute `name` in the attribute text `attrs` of one tag.
fn attr(attrs: &str, name: &str) -> Option<String> {
    let marker = format!(" {name}=\"");
    let at = attrs.find(&marker)? + marker.len();
    Some(unescape(attrs[at..].split('"').next().unwrap_or_default()))
}

/// Whether the attribute text `attrs` of one tag carries the bare attribute `name`; quoted
/// values are not read, so a class word is never taken for one.
fn flag(attrs: &str, name: &str) -> bool {
    let mut quoted = false;
    let bare: String = attrs
        .chars()
        .map(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            if quoted || c == '"' { ' ' } else { c }
        })
        .collect();
    bare.split_whitespace().any(|w| w == name)
}

/// What a browser posts for the first form in `raw` drawing a `_form`: every named, enabled
/// `input` (a checkbox only when ticked), `textarea` and `select` (its selected option, else its
/// first), in document order.
fn own_inputs(raw: &str) -> Vec<(String, String)> {
    let at = raw.find(r#"name="_form""#).unwrap_or_else(|| panic!("no form instance: {raw}"));
    let start = raw[..at].rfind("<form").expect("the form tag");
    let end = at + raw[at..].find("</form>").expect("the form's end");
    let mut pairs = Vec::new();
    let mut rest = &raw[start..end];
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let close = rest.find('>').expect("a closed tag");
        let (kind, attrs) = rest[..close].split_once(' ').unwrap_or((&rest[..close], ""));
        let attrs = format!(" {attrs}");
        let Some(name) = attr(&attrs, "name") else { continue };
        if flag(&attrs, "disabled") {
            continue;
        }
        match kind {
            "input" if attr(&attrs, "type").as_deref() == Some("checkbox") && !flag(&attrs, "checked") => {}
            "input" => pairs.push((name, attr(&attrs, "value").unwrap_or_default())),
            "textarea" => {
                let text = &rest[close + 1..];
                pairs.push((name, unescape(&text[..text.find("</textarea>").expect("a closed textarea")])));
            }
            "select" => {
                let text = &rest[close + 1..];
                let options = &text[..text.find("</select>").expect("a closed select")];
                let mut drawn = options.split("<option").skip(1);
                let picked = drawn.clone().find(|o| o.starts_with(" selected")).or_else(|| drawn.next());
                let value = picked.and_then(|o| o.split_once('>')).map(|(_, t)| t.split('<').next());
                let value = value.flatten().unwrap_or_default();
                pairs.push((name, unescape(value)));
            }
            _ => {}
        }
    }
    pairs
}

/// The posted values of `key` among `pairs`.
fn values_of(pairs: &[(String, String)], key: &str) -> Vec<String> {
    pairs.iter().filter(|(k, _)| k == key).map(|(_, v)| v.clone()).collect()
}

/// `pairs` as an `application/x-www-form-urlencoded` body.
fn urlencode(pairs: &[(String, String)]) -> String {
    let enc = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => (b as char).to_string(),
                b' ' => "+".to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

/// An answer's status, its `HX-Retarget` and its body.
async fn answered(resp: Response) -> (StatusCode, Option<String>, String) {
    let status = resp.status();
    let retarget = resp.headers().get("hx-retarget").map(|v| v.to_str().unwrap().to_string());
    (status, retarget, body_string(resp).await)
}

/// An optional field `key` of `kind` with `default`.
fn plain_field(key: &str, kind: controlplane::FieldKind, default: Option<&str>) -> controlplane::Field {
    controlplane::Field {
        key: key.to_string(),
        label: key.to_string(),
        kind,
        required: false,
        help: None,
        default: default.map(str::to_string),
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

/// A modal `Then::Form` row action of `fields`.
fn modal_form_of(id: &str, fields: Vec<controlplane::Field>) -> ActionDecl {
    let spec = controlplane::FormSpec { fields, ..moded_spec(Vec::new()) };
    let point = ActionPoint::RowAction("player".to_string());
    ActionDecl { then: Then::Form(spec), ..action_decl(id, point, true) }
}

/// Settle: an `Ok`, a `NoOp`, a `Conflict` and a conflict error consume the form instance,
/// so its resubmit is a repeat that never invokes; `FieldErrors` and a failed invoke release
/// it, so its resubmit invokes.
#[tokio::test(flavor = "multi_thread")]
async fn settle_consumes_applied_and_conflicting_invokes_and_releases_the_rest() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-settle");
    let cookie = operator_cookie(&pool, &user).await;
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form("adjust")], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (modal, post) = ("/admin/_action/ledger/adjust?entity=player:p-1", "/admin/_action/ledger/adjust");
    let refused = BTreeMap::from([("why".to_string(), "refused".to_string())]);
    let cases: Vec<(Result<InvokeOutcome, opsapi::Error>, bool, &str)> = vec![
        (Ok(done(&user)), true, "Ok"),
        (Ok(InvokeOutcome::NoOp { message: "unchanged".to_string() }), true, "NoOp"),
        (Ok(InvokeOutcome::Conflict { current_revision: 4 }), true, "Conflict"),
        (Err(opsapi::Error::conflict("stale")), true, "a conflict error"),
        (Ok(InvokeOutcome::FieldErrors(refused)), false, "FieldErrors"),
        (Err(opsapi::Error::internal("ledger down")), false, "a failed invoke"),
    ];
    for (outcome, consumed, why) in cases {
        let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
        let form_id = form_id_of(&raw);
        match outcome {
            Ok(outcome) => *ledger.outcome.lock().unwrap() = outcome,
            Err(error) => *ledger.failure.lock().unwrap() = Some(error),
        }
        let body = format!("_csrf=csrf&_form={form_id}");
        let before = ledger.calls().len();
        let _ = portal_send(&engine, &st, &cookie, post, &body, false).await;
        assert_eq!(ledger.calls().len(), before + 1, "{why}: invokes");
        let want = if consumed { (true, true) } else { (false, false) };
        assert_eq!(claim_state(&pool, &form_id).await, want, "{why}: (claimed, consumed)");

        *ledger.outcome.lock().unwrap() = done(&user);
        let resend = portal_send(&engine, &st, &cookie, post, &body, false);
        if consumed {
            assert_repeated(&pool, &user, resend, false, why).await;
            assert_eq!(ledger.calls().len(), before + 1, "{why}: a consumed instance never invokes again");
        } else {
            assert_completed(&resend.await, why);
            assert_eq!(ledger.calls().len(), before + 2, "{why}: a released instance invokes again");
        }
    }

    cleanup_user(&pool, &user).await;
}

/// An `Ok` whose `admin.action` append fails answers the 500 toast and is still consumed:
/// the action applied, so a resubmit of the instance is a repeat and never invokes twice.
#[tokio::test(flavor = "multi_thread")]
async fn an_ok_whose_audit_append_fails_is_still_consumed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-audit-fails");
    let cookie = operator_cookie(&pool, &user).await;
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form("adjust")], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let post = "/admin/_action/ledger/adjust";

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}");
    let refusal = refuse_audit(&pool, &uniq("t-refuse-audit"), &user).await;
    let (status, retarget, raw) = answered(portal_send(&engine, &st, &cookie, post, &body, true).await).await;
    drop(refusal);
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{raw}");
    assert!(raw.contains("action applied but audit append failed"), "{raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"), "the toast lands in the modal root");
    assert_eq!(claim_state(&pool, &form_id).await, (true, true), "the applied instance is consumed");
    let resend = portal_send(&engine, &st, &cookie, post, &body, false);
    assert_repeated(&pool, &user, resend, false, "a resubmit after the failed append").await;
    assert_eq!(ledger.calls().len(), 1, "an applied instance invokes once");

    cleanup_user(&pool, &user).await;
}

/// A token-less click answered `FieldErrors` is a 422 toast and released, so the next click
/// invokes; one answered `Conflict` is a 409 toast and consumes the click. Neither draws a
/// modal, and both toasts land in `#modal-root`.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_less_field_errors_or_conflict_is_a_toast_settled_by_the_table() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-click-toasts");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("player".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), kick, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (post, body) = ("/admin/_action/ledger/kick", "_csrf=csrf&_entity=player:p-1");
    let who = crate::engine::actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let id = crate::engine::actions::click_row_id(&who, Some(&player_ref("p-1")), None);

    let refused = BTreeMap::from([("why".to_string(), "refused".to_string())]);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::FieldErrors(refused);
    let (status, retarget, raw) = answered(portal_send(&engine, &st, &cookie, post, body, true).await).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert!(raw.contains("why: refused"), "the field errors are the toast: {raw}");
    assert!(!raw.contains(r#"class="modal""#), "a click's field errors draw no modal: {raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"));
    assert_eq!(claim_state(&pool, &id).await, (false, false), "field errors release the click");

    *ledger.outcome.lock().unwrap() = InvokeOutcome::Conflict { current_revision: 2 };
    let (status, retarget, raw) = answered(portal_send(&engine, &st, &cookie, post, body, true).await).await;
    assert_eq!(status, StatusCode::CONFLICT, "{raw}");
    assert!(raw.contains("This changed since you opened it"), "{raw}");
    assert!(!raw.contains(r#"class="modal""#), "a click's conflict draws no modal: {raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"));
    assert_eq!(ledger.calls().len(), 2, "the released click invoked again");
    assert_eq!(claim_state(&pool, &id).await, (true, true), "a conflict consumes the click");

    cleanup_user(&pool, &user).await;
}

/// A panel form drawn by the portal carries `_csrf` and `_form`, and a Multi default
/// `["a,b"]` ticks exactly one box. Posting back exactly what it draws takes the form path
/// and invokes. A failed invoke is a toast retargeted to `#modal-root`; a 422 re-render
/// replaces the panel with the same `_csrf` and `_form`, every ticked Multi box still
/// ticked and Save enabled; posting that back answered `Conflict` is a 409 re-render with
/// Save disabled, and the consumed instance's repeat is a retargeted toast.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_posts_its_own_inputs_and_re_renders_its_422_and_409() {
    use controlplane::FieldKind;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-rerender");
    let cookie = operator_cookie(&pool, &user).await;
    let save = vec![action_decl("save", ActionPoint::PanelForm("funds".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", vec![player_tab("funds", "funds")], save, true)), &user);
    let options = |o: &[&str]| o.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let fields = vec![
        plain_field("note", FieldKind::String, Some("hi")),
        plain_field("regions", FieldKind::Multi(options(&["a", "b", "c"])), Some(r#"["a"]"#)),
        plain_field("tags", FieldKind::Multi(options(&["a", "b", "a,b"])), Some(r#"["a,b"]"#)),
    ];
    let spec = controlplane::FormSpec { fields, ..moded_spec(Vec::new()) };
    *ledger.form.lock().unwrap() = Some(Primitive::Form(spec));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let post = "/admin/_action/ledger/save";
    let save_enabled = r#"<button type="submit" class="btn primary">"#;
    let save_disabled = r#"<button type="submit" class="btn primary" disabled>"#;

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = own_inputs(&raw);
    let form_id = form_id_of(&raw);
    assert_eq!(values_of(&drawn, "_csrf"), vec!["csrf".to_string()], "the form carries _csrf: {raw}");
    assert_eq!(values_of(&drawn, "_form"), vec![form_id.clone()], "the form carries _form: {raw}");
    assert_eq!(values_of(&drawn, "tags"), vec!["a,b".to_string()], "a default [\"a,b\"] ticks one box: {raw}");
    let mut posted: Vec<(String, String)> = drawn.into_iter().filter(|(k, _)| k != "regions").collect();
    posted.extend(["a", "c"].map(|v| ("regions".to_string(), v.to_string())));

    *ledger.failure.lock().unwrap() = Some(opsapi::Error::internal("ledger down"));
    let resp = portal_send(&engine, &st, &cookie, post, &urlencode(&posted), true).await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{raw}");
    assert!(raw.contains("ledger down"), "{raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"), "a panel form's toast lands in the modal root");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "posting its own inputs back invokes");
    assert_eq!(calls[0].request_id.as_deref(), Some(form_id.as_str()), "on the form path");
    let want = BTreeMap::from([
        ("note".to_string(), "hi".to_string()),
        ("regions".to_string(), r#"["a","c"]"#.to_string()),
        ("tags".to_string(), r#"["a,b"]"#.to_string()),
    ]);
    assert_eq!(calls[0].input, want, "the drawn inputs reach the module");

    let errors = BTreeMap::from([("regions".to_string(), "pick fewer".to_string())]);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::FieldErrors(errors);
    let resp = portal_send(&engine, &st, &cookie, post, &urlencode(&posted), true).await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert_eq!(retarget, None, "a re-render replaces the panel");
    assert!(raw.contains("pick fewer"), "{raw}");
    let shown = own_inputs(&raw);
    assert_eq!(values_of(&shown, "_csrf"), vec!["csrf".to_string()], "the 422 keeps _csrf: {raw}");
    assert_eq!(values_of(&shown, "_form"), vec![form_id.clone()], "the 422 keeps _form: {raw}");
    assert_eq!(values_of(&shown, "regions"), vec!["a".to_string(), "c".to_string()], "every ticked box: {raw}");
    assert_eq!(values_of(&shown, "tags"), vec!["a,b".to_string()], "{raw}");
    assert!(raw.contains(save_enabled), "a 422 leaves Save enabled: {raw}");

    *ledger.outcome.lock().unwrap() = InvokeOutcome::Conflict { current_revision: 9 };
    let resp = portal_send(&engine, &st, &cookie, post, &urlencode(&shown), true).await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::CONFLICT, "{raw}");
    assert_eq!(retarget, None, "a re-render replaces the panel");
    assert_eq!(ledger.calls().len(), 3, "the re-rendered inputs posted back invoke");
    assert!(raw.contains("now revision 9"), "the conflict banner: {raw}");
    assert_eq!(form_id_of(&raw), form_id, "the 409 keeps _form");
    assert!(raw.contains(save_disabled) && !raw.contains(save_enabled), "a 409 disables Save: {raw}");
    assert_eq!(claim_state(&pool, &form_id).await, (true, true), "a conflict consumes the instance");

    let resp = portal_send(&engine, &st, &cookie, post, &urlencode(&shown), true).await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains("Already submitted"), "{raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"), "the repeat toast lands in the modal root");
    assert_eq!(ledger.calls().len(), 3, "a consumed instance never invokes again");

    cleanup_user(&pool, &user).await;
}

/// A modal drawn by the portal carries `_csrf` and `_form`; posting back exactly what it
/// draws takes the form path and invokes with its fields' values.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_posts_its_own_inputs_back_and_invokes() {
    use controlplane::FieldKind;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-own");
    let cookie = operator_cookie(&pool, &user).await;
    let fields = vec![plain_field("note", FieldKind::String, Some("hi")), plain_field("qty", FieldKind::Int, Some("3"))];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form_of("adjust", fields)], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = own_inputs(&raw);
    let form_id = form_id_of(&raw);
    assert_eq!(values_of(&drawn, "_csrf"), vec!["csrf".to_string()], "the modal carries _csrf: {raw}");
    assert_eq!(values_of(&drawn, "_form"), vec![form_id.clone()], "the modal carries _form: {raw}");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &urlencode(&drawn), false).await;
    assert_completed(&resp, "the modal's own inputs");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].request_id.as_deref(), Some(form_id.as_str()), "on the form path");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string()), ("qty".to_string(), "3".to_string())]);
    assert_eq!(calls[0].input, want, "the drawn inputs reach the module");

    cleanup_user(&pool, &user).await;
}

/// A pre-invoke refusal releases the claim, so the corrected resubmit of the same instance
/// invokes: a field that does not decode (422), a wrong type-to-confirm (422) and an action
/// `admit` refuses (403; the action's role raised between the GET and the POST).
#[tokio::test(flavor = "multi_thread")]
async fn a_pre_invoke_refusal_releases_and_the_corrected_resubmit_invokes() {
    use controlplane::FieldKind;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-pre-invoke");
    let cookie = operator_cookie(&pool, &user).await;
    let confirm = controlplane::ConfirmSpec {
        title: "Wipe".to_string(),
        body: "Wipe the player.".to_string(),
        tone: controlplane::ConfirmTone::Danger,
        impact: Vec::new(),
        reason: controlplane::ReasonReq::None,
        reason_hint: None,
        type_to_confirm: Some("p-1".to_string()),
        confirm_label: "Wipe".to_string(),
    };
    let row = ActionPoint::RowAction("player".to_string());
    let wipe = ActionDecl { then: Then::Confirm(confirm), ..action_decl("wipe", row, true) };
    let actions = |min_role: Role| {
        let count = modal_form_of("count", vec![plain_field("qty", FieldKind::Int, None)]);
        vec![count, wipe.clone(), ActionDecl { min_role, ..modal_form("adjust") }]
    };
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions(Role::Viewer), true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let raised = Held::new(player_owner(module("ledger", Vec::new(), actions(Role::Admin), true)), &user);
    let raised_engine = Arc::new(sourced(vec![raised.clone() as Arc<dyn controlplane::Provider>]).await);

    let cases = [
        ("count", "&qty=x", "&qty=2", StatusCode::UNPROCESSABLE_ENTITY, "a field that does not decode"),
        ("wipe", "&_confirm=p-2", "&_confirm=p-1", StatusCode::UNPROCESSABLE_ENTITY, "a wrong type-to-confirm"),
    ];
    for (action, wrong, right, refusal, why) in cases {
        let (_, raw) = portal_get(&engine, &st, &cookie, &format!("/admin/_action/ledger/{action}?entity=player:p-1")).await;
        let form_id = form_id_of(&raw);
        let (post, before) = (format!("/admin/_action/ledger/{action}"), ledger.calls().len());
        let (status, raw) = portal_post(&engine, &st, &cookie, &post, &format!("_csrf=csrf&_form={form_id}{wrong}")).await;
        assert_eq!(status, refusal, "{why}: {raw}");
        assert_eq!(ledger.calls().len(), before, "{why}: never invokes");
        assert_eq!(claim_state(&pool, &form_id).await, (false, false), "{why}: releases the claim");
        let resp = portal_send(&engine, &st, &cookie, &post, &format!("_csrf=csrf&_form={form_id}{right}"), false).await;
        assert_completed(&resp, why);
        assert_eq!(ledger.calls().len(), before + 1, "{why}: the corrected resubmit invokes");
    }

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}");
    let (status, raw) = portal_post(&raised_engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an action admit refuses: {raw}");
    assert!(raised.calls().is_empty(), "a refused admit never invokes");
    assert_eq!(claim_state(&pool, &form_id).await, (false, false), "a refused admit releases the claim");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body, false).await;
    assert_completed(&resp, "the resubmit once admitted");
    assert_eq!(ledger.calls().len(), 3, "the admitted resubmit invokes");

    cleanup_user(&pool, &user).await;
}

/// The `admin.forms` rows minted for `login`.
async fn forms_of(pool: &PgPool, login: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM admin.forms WHERE login = $1")
        .bind(login)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Makes every `admin.forms` insert for `login` fail until the returned guard drops.
async fn refuse_mint(pool: &PgPool, name: &str, login: &str) -> Stall {
    assert!(!login.contains('\''), "the login is quoted into the trigger");
    let function = format!(
        "CREATE FUNCTION admin.\"{name}\"() RETURNS trigger LANGUAGE plpgsql AS $f$ \
         BEGIN RAISE EXCEPTION 'mint refused'; END $f$"
    );
    let trigger = format!(
        "CREATE TRIGGER \"{name}\" BEFORE INSERT ON admin.forms FOR EACH ROW \
         WHEN (NEW.login = '{login}') EXECUTE FUNCTION admin.\"{name}\"()"
    );
    sqlx::query(sqlx::AssertSqlSafe(function)).execute(pool).await.unwrap();
    let refusal = Stall { pool: pool.clone(), name: name.to_string(), table: "admin.forms" };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    refusal
}

/// A portal GET sent as htmx sends it, answered in full.
async fn portal_get_htmx(engine: &Arc<Engine>, st: &Arc<AdminState>, cookie: &str, uri: &str) -> Response {
    let portal = crate::routes::Portal { st: st.clone(), engine: engine.clone() };
    let req = Request::builder().uri(uri).header("cookie", cookie).header("hx-request", "true");
    crate::routes::router(portal).oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
}

/// A confirm of no reason, asking for `type_to_confirm` when given.
fn confirm_spec(type_to_confirm: Option<&str>) -> controlplane::ConfirmSpec {
    controlplane::ConfirmSpec {
        title: "Skip".to_string(),
        body: "Skip the event.".to_string(),
        tone: controlplane::ConfirmTone::Danger,
        impact: Vec::new(),
        reason: controlplane::ReasonReq::None,
        reason_hint: None,
        type_to_confirm: type_to_confirm.map(str::to_string),
        confirm_label: "Skip".to_string(),
    }
}

/// A Money field drawn by the portal and posted back as drawn, its currency picked in a
/// select keyed `<key>__currency`, reaches the module as one Money object.
#[tokio::test(flavor = "multi_thread")]
async fn a_money_field_drawn_by_the_portal_posts_back_as_one_money_object() {
    use controlplane::{FieldKind, FieldValue};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-money-own");
    let cookie = operator_cookie(&pool, &user).await;
    let kind = FieldKind::Money(vec!["gold".to_string(), "gems".to_string()]);
    let price = plain_field("price", kind.clone(), Some(r#"{"amount":"12.5","currency":"gems"}"#));
    let grant = vec![modal_form_of("grant", vec![price])];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), grant, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/grant?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = own_inputs(&raw);
    assert_eq!(values_of(&drawn, "price__currency"), vec!["gems".to_string()], "the default's currency: {raw}");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/grant", &urlencode(&drawn), false).await;
    assert_completed(&resp, "the Money form's own inputs");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].input.keys().collect::<Vec<_>>(), vec!["price"], "the currency key never reaches the module");
    let want = FieldValue::Money { amount: "12.5".to_string(), currency: "gems".to_string() };
    assert_eq!(controlplane::decode_field(&kind, &calls[0].input["price"]), Ok(want));

    cleanup_user(&pool, &user).await;
}

/// A form body carrying a key its spec does not draw, or a non-Multi key twice, is a 400 that
/// never invokes and releases the claim, so the corrected resubmit invokes.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_or_repeated_key_is_a_400_that_releases_the_claim() {
    use controlplane::FieldKind;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-form-keys");
    let cookie = operator_cookie(&pool, &user).await;
    let count = modal_form_of("count", vec![plain_field("qty", FieldKind::Int, None)]);
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![count], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/count?entity=player:p-1").await;
    let form_id = form_id_of(&raw);
    let post = "/admin/_action/ledger/count";

    for (wrong, why) in [("&qty=1&bogus=1", "an unknown key"), ("&qty=1&qty=2", "a repeated key")] {
        let body = format!("_csrf=csrf&_form={form_id}{wrong}");
        let (status, raw) = portal_post(&engine, &st, &cookie, post, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {raw}");
        assert!(ledger.calls().is_empty(), "{why}: never invokes");
        assert_eq!(claim_state(&pool, &form_id).await, (false, false), "{why}: releases the claim");
    }
    let resp = portal_send(&engine, &st, &cookie, post, &format!("_csrf=csrf&_form={form_id}&qty=2"), false).await;
    assert_completed(&resp, "the corrected resubmit");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "the corrected resubmit invokes");
    assert_eq!(calls[0].input, BTreeMap::from([("qty".to_string(), "2".to_string())]));

    cleanup_user(&pool, &user).await;
}

/// A token-less click sends an empty `input`. It is a 400 with zero calls when it posts a field
/// key, names an action that must be submitted from its form (`Then::Form`, `Then::Confirm`, a
/// `PanelForm`) or carries an `_item` over `controlplane::MAX_ITEM_BYTES`; an action that is not
/// implemented is a 403 with zero calls.
#[tokio::test(flavor = "multi_thread")]
async fn token_less_refusals_never_invoke() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-click-refusals");
    let cookie = operator_cookie(&pool, &user).await;
    let row = ActionPoint::RowAction("player".to_string());
    let actions = vec![
        action_decl("kick", row.clone(), true),
        action_decl("off", row.clone(), false),
        modal_form("adjust"),
        ActionDecl { then: Then::Confirm(confirm_spec(None)), ..action_decl("wipe", row, true) },
        action_decl("save", ActionPoint::PanelForm("funds".to_string()), true),
    ];
    let ledger = Held::new(player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let long = "x".repeat(controlplane::MAX_ITEM_BYTES + 1);
    let cases = [
        ("kick", "&qty=1".to_string(), StatusCode::BAD_REQUEST, "a field key"),
        ("adjust", String::new(), StatusCode::BAD_REQUEST, "a Then::Form action"),
        ("wipe", String::new(), StatusCode::BAD_REQUEST, "a Then::Confirm action"),
        ("save", String::new(), StatusCode::BAD_REQUEST, "a PanelForm action"),
        ("kick", format!("&_item={long}"), StatusCode::BAD_REQUEST, "an over-cap _item"),
        ("off", String::new(), StatusCode::FORBIDDEN, "an action that is not implemented"),
    ];
    for (action, extra, want, why) in cases {
        let body = format!("_csrf=csrf&_entity=player:p-1{extra}");
        let (status, raw) = portal_post(&engine, &st, &cookie, &format!("/admin/_action/ledger/{action}"), &body).await;
        assert_eq!(status, want, "{why}: {raw}");
        assert!(ledger.calls().is_empty(), "{why}: never invokes");
    }

    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/kick", "_csrf=csrf&_entity=player:p-1", false);
    assert_completed(&resp.await, "a plain click");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "a plain click invokes");
    assert!(calls[0].input.is_empty(), "a click's input is empty");

    cleanup_user(&pool, &user).await;
}

/// A modal GET of a `Then::Link` action answers `HX-Redirect` to the link; of a `Then::Invoke`
/// action, or with an over-cap `?item=`, a 400. None of them mints a row.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_get_of_a_link_redirects_and_of_an_invoke_is_a_400_minting_no_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-get");
    let cookie = operator_cookie(&pool, &user).await;
    let row = ActionPoint::RowAction("player".to_string());
    let actions = vec![
        ActionDecl { then: Then::Link(Link::Entity(player_ref("p-2"))), ..action_decl("open", row.clone(), true) },
        action_decl("kick", row, true),
        modal_form("adjust"),
    ];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let resp = portal_get_htmx(&engine, &st, &cookie, "/admin/_action/ledger/open?entity=player:p-1").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let to = resp.headers().get("hx-redirect").map(|v| v.to_str().unwrap().to_string());
    assert_eq!(to.as_deref(), Some("/admin/e/player/p-2"), "a link action redirects to its link");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/kick?entity=player:p-1").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a Then::Invoke action has no modal: {raw}");
    let long = format!("/admin/_action/ledger/adjust?entity=player:p-1&item={}", "x".repeat(controlplane::MAX_ITEM_BYTES + 1));
    let (status, raw) = portal_get(&engine, &st, &cookie, &long).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an over-cap item: {raw}");
    assert_eq!(forms_of(&pool, &user).await, 0, "no modal GET above mints a row");

    cleanup_user(&pool, &user).await;
}

/// A modal GET asks `prepare` only for an admitted action declaring it: a denied, not
/// implemented or read-only one is refused first, and one without `prepare` is never asked.
/// The prepared confirm's `type_to_confirm`, not the declared one, is what the submit
/// enforces; a failed `prepare` or one answering another variant is a toast minting no row.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_prepares_only_an_admitted_action_and_submits_against_the_prepared_spec() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-prepare");
    let cookie = operator_cookie(&pool, &user).await;
    let row = ActionPoint::RowAction("player".to_string());
    let prepared = |id: &str, point: ActionPoint| ActionDecl {
        then: Then::Confirm(confirm_spec(None)),
        prepare: true,
        ..action_decl(id, point, true)
    };
    let saves = ContributionDecl { readonly: Some("inspection only".to_string()), ..player_tab("saves", "saves") };
    let actions = vec![
        prepared("skip", row.clone()),
        ActionDecl { min_role: Role::Admin, ..prepared("purge", row.clone()) },
        ActionDecl { implemented: false, ..prepared("later", row.clone()) },
        prepared("wipe", ActionPoint::PanelTool("saves".to_string())),
        ActionDecl { prepare: false, ..prepared("plain", row) },
    ];
    let ledger = Held::new(player_owner(module("ledger", vec![saves], actions, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let modal = |action: &str| format!("/admin/_action/ledger/{action}?entity=player:p-1&item=evt-9");
    let prepares = || ledger.prepares.load(Ordering::SeqCst);

    let refused = [("purge", "a denied action"), ("later", "an action not implemented"), ("wipe", "a read-only one")];
    for (action, why) in refused {
        let (status, raw) = portal_get(&engine, &st, &cookie, &modal(action)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{why}: {raw}");
    }
    assert_eq!(prepares(), 0, "a refused action is never prepared");
    let (status, raw) = portal_get(&engine, &st, &cookie, &modal("plain")).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(prepares(), 0, "an action without prepare is never prepared");
    let minted = forms_of(&pool, &user).await;

    *ledger.prepared.lock().unwrap() = Err(opsapi::Error::unavailable("plane down"));
    let (status, raw) = portal_get(&engine, &st, &cookie, &modal("skip")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("plane down"), "a failed prepare is the toast: {raw}");
    *ledger.prepared.lock().unwrap() = Ok(Then::Form(moded_spec(Vec::new())));
    let (status, raw) = portal_get(&engine, &st, &cookie, &modal("skip")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "another variant: {raw}");
    assert_eq!(prepares(), 2);
    assert_eq!(forms_of(&pool, &user).await, minted, "a failed prepare mints no row");

    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(Some("evt-9"))));
    let (status, raw) = portal_get(&engine, &st, &cookie, &modal("skip")).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/skip", &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "the prepared type-to-confirm is required: {raw}");
    let typed = format!("{body}&_confirm=evt-9");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/skip", &typed, false).await;
    assert_completed(&resp, "the prepared type-to-confirm typed");
    assert_eq!(ledger.calls().len(), 1, "only the confirmed submit invokes");

    cleanup_user(&pool, &user).await;
}

/// A failed mint is the 503 "Form unavailable" toast on a modal and an error panel saying
/// "Form unavailable" on a panel form; neither draws a form instance.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_mint_is_a_toast_on_a_modal_and_an_error_panel_on_a_panel() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-mint-fails");
    let cookie = operator_cookie(&pool, &user).await;
    let actions = vec![modal_form("adjust"), action_decl("save", ActionPoint::PanelForm("funds".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true)), &user);
    *ledger.form.lock().unwrap() = Some(Primitive::Form(moded_spec(Vec::new())));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let refusal = refuse_mint(&pool, &uniq("t-refuse-mint"), &user).await;

    let resp = portal_get_htmx(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("Form unavailable"), "{raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"), "the toast lands in the modal root");
    let panel = "/admin/_panel/ledger/funds?entity=player:p-1";
    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"data-state="error""#) && raw.contains("Form unavailable"), "{raw}");
    assert!(!raw.contains("Form unavailable:"), "the mint failure, not a spec error: {raw}");
    assert!(!raw.contains(r#"name="_form""#), "no form instance is drawn: {raw}");
    assert_eq!(forms_of(&pool, &user).await, 0);

    drop(refusal);
    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"name="_form""#), "with the mint admitted the same panel serves a form: {raw}");
    assert_eq!(forms_of(&pool, &user).await, 1);

    cleanup_user(&pool, &user).await;
}

/// An `ok` Form panel whose spec cannot be served (a `__` field key, an undecodable readonly
/// default) renders an error panel; one whose `PanelForm` action the viewer may not use, or
/// that has none, renders readonly. None of them mints a row.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_that_cannot_be_served_or_used_mints_no_row() {
    use controlplane::{Field, FieldKind};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-unserved");
    let cookie = operator_cookie(&pool, &user).await;
    let save = || action_decl("save", ActionPoint::PanelForm("funds".to_string()), true);
    let spec = |field: Field| controlplane::FormSpec { fields: vec![field], ..moded_spec(Vec::new()) };
    let undecodable = Field { readonly: true, ..plain_field("qty", FieldKind::Int, Some("x")) };
    let cases = [
        (spec(plain_field("a__b", FieldKind::String, None)), vec![save()], "error", "a __ field key"),
        (spec(undecodable), vec![save()], "error", "an undecodable readonly default"),
        (
            spec(plain_field("note", FieldKind::String, None)),
            vec![ActionDecl { min_role: Role::Admin, ..save() }],
            "readonly",
            "a PanelForm action the viewer may not use",
        ),
        (spec(plain_field("note", FieldKind::String, None)), Vec::new(), "readonly", "no PanelForm action"),
    ];
    for (form, actions, state, why) in cases {
        let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
        let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(form)))]);
        let engine = Arc::new(sourced(vec![ledger as Arc<dyn controlplane::Provider>]).await);
        let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
        assert_eq!(status, StatusCode::OK, "{why}: {raw}");
        assert!(raw.contains(&format!(r#"data-state="{state}""#)), "{why} renders {state}: {raw}");
        assert!(!raw.contains(r#"name="_form""#), "{why}: no form instance: {raw}");
    }
    assert_eq!(forms_of(&pool, &user).await, 0, "no panel above mints a row");

    cleanup_user(&pool, &user).await;
}

/// A `NoOp` answers a 303 whose flash is an `Info` toast of its message, and its
/// `admin.action` detail is `noop: <message>`.
#[tokio::test(flavor = "multi_thread")]
async fn a_noop_is_a_303_with_an_info_flash_and_a_noop_audit() {
    use crate::engine::actions::{take_flash, FlashTone};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-noop");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("player".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), kick, true)), &user);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::NoOp { message: "already kicked".to_string() };
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let body = "_csrf=csrf&_entity=player:p-1";
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/kick", body, false).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let at = location_of(&resp);
    let token = at.split("reveal=").nth(1).and_then(|t| t.split('&').next()).unwrap_or_else(|| panic!("a flash: {at}"));
    let flash = take_flash(&pool, token).await.expect("the stashed flash");
    assert_eq!((flash.message.as_str(), flash.tone), ("already kicked", FlashTone::Info));
    let detail: String = sqlx::query_scalar(
        "SELECT payload->>'detail' FROM asyncevents.events
         WHERE topic = 'admin.action' AND payload->>'actor' = $1 AND payload->>'action' = 'ledger.kick'",
    )
    .bind(&user)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(detail, "noop: already kicked");

    cleanup_user(&pool, &user).await;
}

/// An unknown `range` is a 400 from `GET /admin` and from a dashboard panel's route, which
/// never asks the provider; a known one serves the panel.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_range_is_a_400_on_the_dashboard_and_its_panel_route() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-range");
    let cookie = operator_cookie(&pool, &user).await;
    let tile = contribution("players", Point::DashboardTile, Role::Viewer);
    let ops = Recording::new(module("ops", vec![tile], Vec::new(), false), &[(
        "players",
        answer(Primitive::KpiTile(kpi_tile(Vec::new(), None))),
    )]);
    let engine = Arc::new(sourced(vec![ops.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin?range=30d").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ops/players?range=30d").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(ops.calls().is_empty(), "an unknown range never reaches the provider");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ops/players?range=7d").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(ops.calls().len(), 1);

    cleanup_user(&pool, &user).await;
}

/// The dashboard subtitle and the sidebar draw the configured deployment name and the workspace
/// version; with no name they draw "—" and no process count or topology.
#[tokio::test]
async fn dashboard_draws_the_deployment_name_and_version() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, mut st) = wired(&pool, false, true).await;
    let user = uniq("t-deploy");
    let cookie = operator_cookie(&pool, &user).await;
    let engine = Arc::new(sourced(Vec::new()).await);
    let v = env!("CARGO_PKG_VERSION");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(&format!("— · Swarog {v}")), "{raw}");
    assert!(!raw.contains("processes"), "{raw}");

    Arc::get_mut(&mut st).expect("the state is not shared yet").deployment = Some("test-deploy".to_string());
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(&format!("test-deploy · Swarog {v}")), "{raw}");
    assert!(raw.contains(r#"<div class="brand-sub">test-deploy</div>"#), "{raw}");

    cleanup_user(&pool, &user).await;
}

// ---- classify_form / classify_click tables -------------------------------------------
//
// The two classifiers read no clock: each case passes the row as the classifying SELECT
// returned it and that SELECT's Postgres `now` (microseconds), so every boundary is exact.

mod classify {
    use crate::engine::actions::{classify_click, classify_form, Claim, Claimant, FormRow, StoredSpec};

    const NOW: i64 = 1_800_000_000_000_000;

    fn ago(micros: i64) -> Option<i64> {
        Some(NOW - micros)
    }

    fn who() -> Claimant {
        Claimant { login: "op".to_string(), module: "ledger".to_string(), action: "grant".to_string() }
    }

    /// A free row of `who()`: unclaimed, unconsumed, expiring a minute after `NOW`.
    fn free(spec: StoredSpec) -> FormRow {
        FormRow {
            id: "f-1".to_string(),
            login: "op".to_string(),
            module: "ledger".to_string(),
            action: "grant".to_string(),
            contribution: None,
            entity: None,
            item: None,
            items: Vec::new(),
            spec,
            generation: 0,
            incarnation: "i-1".to_string(),
            claimed_at: None,
            consumed_at: None,
            expires_at: NOW + 60_000_000,
        }
    }

    fn form() -> FormRow {
        free(StoredSpec::Form { form: Box::new(super::moded_spec(Vec::new())), chrome: Default::default() })
    }

    fn click() -> FormRow {
        free(StoredSpec::Click)
    }

    /// Each step 5 table row in order, its boundaries, and the row order: a mismatch beats a
    /// repeat, a repeat beats expiry.
    #[test]
    fn classify_form_follows_the_table_in_order() {
        let other_login = FormRow { login: "other".to_string(), ..form() };
        let other_module = FormRow { module: "other".to_string(), ..form() };
        let other_action = FormRow { action: "other".to_string(), ..form() };
        let cases: Vec<(&str, Option<FormRow>, Claim)> = vec![
            ("1: a missing row", None, Claim::Reject),
            ("2: a click row posted as a form", Some(click()), Claim::Reject),
            ("2: another login's free row", Some(other_login.clone()), Claim::Reject),
            ("2: another module", Some(other_module), Claim::Reject),
            ("2: another action", Some(other_action), Claim::Reject),
            (
                "2 before 3: another login's consumed row",
                Some(FormRow { consumed_at: ago(1), ..other_login }),
                Claim::Reject,
            ),
            ("3: consumed", Some(FormRow { consumed_at: ago(60_000_000), ..form() }), Claim::Repeated),
            ("3: claimed 29.99 s ago", Some(FormRow { claimed_at: ago(29_990_000), ..form() }), Claim::Repeated),
            ("3: claimed exactly 30 s ago", Some(FormRow { claimed_at: ago(30_000_000), ..form() }), Claim::Repeated),
            (
                "3 before 4: expired, claimed < 30 s ago",
                Some(FormRow { claimed_at: ago(1_000_000), expires_at: NOW - 1, ..form() }),
                Claim::Repeated,
            ),
            (
                "3 before 4: expired and consumed",
                Some(FormRow { consumed_at: ago(1), expires_at: NOW - 1, ..form() }),
                Claim::Repeated,
            ),
            ("4: expired", Some(FormRow { expires_at: NOW - 1, ..form() }), Claim::Reject),
            ("4: expiring exactly now", Some(FormRow { expires_at: NOW, ..form() }), Claim::Reject),
            (
                "4: expired, claimed 30.01 s ago",
                Some(FormRow { claimed_at: ago(30_010_000), expires_at: NOW - 1, ..form() }),
                Claim::Reject,
            ),
            ("5: claimed 30.01 s ago", Some(FormRow { claimed_at: ago(30_010_000), ..form() }), Claim::Retry),
            ("5: free (released between UPDATE and SELECT)", Some(form()), Claim::Retry),
        ];
        for (case, row, want) in cases {
            assert_eq!(classify_form(row.as_ref(), &who(), NOW), want, "{case}");
        }
    }

    /// The inverse of the click claim's WHERE, first match wins: missing, mismatch, held or
    /// recently consumed, anything else.
    #[test]
    fn classify_click_is_the_inverse_of_the_claim() {
        let other_login = FormRow { login: "other".to_string(), ..click() };
        let cases: Vec<(&str, Option<FormRow>, Claim)> = vec![
            ("a missing row (wiped between upsert and UPDATE)", None, Claim::Retry),
            ("another login's free row", Some(other_login.clone()), Claim::Reject),
            ("another login's held row", Some(FormRow { claimed_at: ago(1), ..other_login }), Claim::Reject),
            ("another module", Some(FormRow { module: "other".to_string(), ..click() }), Claim::Reject),
            ("another action", Some(FormRow { action: "other".to_string(), ..click() }), Claim::Reject),
            (
                "claimed 29.99 s ago, unconsumed",
                Some(FormRow { claimed_at: ago(29_990_000), ..click() }),
                Claim::Repeated,
            ),
            (
                "claimed exactly 30 s ago, unconsumed",
                Some(FormRow { claimed_at: ago(30_000_000), ..click() }),
                Claim::Repeated,
            ),
            ("claimed 30.01 s ago, unconsumed", Some(FormRow { claimed_at: ago(30_010_000), ..click() }), Claim::Retry),
            (
                "consumed 4.99 s ago",
                Some(FormRow { claimed_at: ago(6_000_000), consumed_at: ago(4_990_000), ..click() }),
                Claim::Repeated,
            ),
            (
                "consumed exactly 5 s ago",
                Some(FormRow { claimed_at: ago(6_000_000), consumed_at: ago(5_000_000), ..click() }),
                Claim::Repeated,
            ),
            (
                "consumed 5.01 s ago",
                Some(FormRow { claimed_at: ago(6_000_000), consumed_at: ago(5_010_000), ..click() }),
                Claim::Retry,
            ),
            (
                "consumed 5.01 s ago, its claim < 30 s old",
                Some(FormRow { claimed_at: ago(5_020_000), consumed_at: ago(5_010_000), ..click() }),
                Claim::Retry,
            ),
            ("free (claimable between UPDATE and SELECT)", Some(click()), Claim::Retry),
        ];
        for (case, row, want) in cases {
            assert_eq!(classify_click(row.as_ref(), &who(), NOW), want, "{case}");
        }
    }
}
