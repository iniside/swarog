//! `admin` — the GameOps admin module: the operator identity, sessions and login.
//!
//! ## GameOps identity (session auth — replaces the old Basic-auth gate)
//!
//! The module owns schema **`admin`**: `admin.users` (argon2id PHC hashes, minted by
//! the `adminctl` operator CLI — [`migrate_users`] is `pub` so the CLI creates the
//! SAME table), `admin.sessions` (SHA-256 hex of the opaque token + raw per-session CSRF token, 12h TTL, cookie
//! `admin_session`: HttpOnly + SameSite=Strict + Path=/admin, `Secure` unless the
//! dev knob `ADMIN_COOKIE_SECURE=0` opts out — loud warn), and `admin.login_attempts`
//! (asymmetric lockout: a `user:<name>` row locks after 5 consecutive fails, an
//! `ip:<addr>` row after 20, backoff `least(2^fails, 900)` seconds; the client IP is
//! resolved trusted-proxy-aware via `core/httpmw` + `TRUSTED_PROXY_CIDRS`). Every
//! failed login — wrong password, unknown user, locked — answers the SAME generic
//! 401 body: no status/body/timing username oracle (unknown users still burn one
//! argon2 verify against a dummy hash).
//!
//! `POST /admin/logout` requires a `_csrf` field matching the session's CSRF token.
//!
//! Expired `admin.forms` and `admin.reveals` rows are deleted by the writes that add new ones
//! and, on a portal nobody uses, by the module's own timer ([`sweep`]).
//!
//! Durable audit trail: `admin.action` (`controlplane::events::ACTION`) is emitted via
//! `emit_tx` for `login-succeeded` / `login-locked` (user-row threshold) / `logout`,
//! each atomic with its own session or lockout write, and once per control-plane invoke
//! attempt as `{module}.{action}` with a `detail` stating the outcome, in the portal's own
//! transaction after the call returns, so never atomic with the provider's write.
//!
//! `ADMIN_OPEN=1` (explicit-only dev knob, loud warn) disables sessions AND CSRF —
//! a deliberately open local portal. Zero admin users is a WARNED boot, not a
//! failure: `adminctl create-user` mints one (an installer's `--admin` runs it).
//!
//! Routes (mounted via `ctx.mount`, security headers on these routers only):
//! `GET /admin/assets/{tokens.css,fonts.css,fonts/Inter-*.woff2,bundle.css,portal.css,admin.js,htmx.min.js}` (ungated),
//! `GET|POST /admin/login`, `POST /admin/logout`, and the control-plane portal in
//! [`routes`]: `GET /admin`, `/admin/p/{module}/{page}`, `/admin/e/{kind}/{id}`,
//! `/admin/_panel/{module}/{contribution}`, `/admin/_menu/{kind}/{id}`, `/admin/_search`,
//! `GET|POST /admin/_action/{module}/{action}`.

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(test)]
use axum::http::header;
#[cfg(test)]
use axum::http::StatusCode;
#[cfg(test)]
use axum::response::Response;
use bus::Bus;
use lifecycle::{Context, Ddl, Module};
use sqlx::PgPool;
use tokio::sync::Semaphore;

mod assets;
pub mod conformance;
mod drawn_orders;
mod engine;
mod events_provider;
mod fakes;
mod identity;
mod migrations;
mod password;
mod portal_provider;
mod render;
mod routes;
mod session;
mod sweep;
pub(crate) use assets::{
    asset, font, ADMIN_JS, BUNDLE_CSS, CSS, FONTS_CSS, HTMX_JS, INTER_BOLD, INTER_MEDIUM, INTER_REGULAR, JS,
    PORTAL_CSS, TOKENS_CSS,
};
pub use drawn_orders::drawn_orders;
pub use identity::{normalize_username, parse_role, role_name};
pub use migrations::migrate_users;
pub(crate) use migrations::{users_ddl, FORMS_DDL, LOGIN_ATTEMPTS_DDL, REVEALS_DDL, SESSIONS_DDL};
#[cfg(test)]
pub(crate) use password::MAX_USERNAME_BYTES;
pub use password::{argon2_params_for_parity_test, hash_password, verify_password};
pub(crate) use password::{password_within_cap, username_within_cap, ArgonVerifier, PasswordVerifier, DUMMY_HASH};
#[cfg(test)]
pub(crate) use session::{backoff_secs, GENERIC_LOGIN_ERROR, SESSION_COOKIE, USER_LOCK_THRESHOLD};
pub(crate) use session::{
    new_token, prune_expired_reveals, router, security_headers, see_other, token_digest, AdminState, Authed, REVEAL_TTL,
};

// ---------------------------------------------------------------------------
// Module
// ---------------------------------------------------------------------------

/// The admin portal module. `register` (phase 1) captures the pool + bus; `init`
/// (phase 2, wiring only — no I/O) compiles the templates, reads the dev knobs, and
/// mounts the router; `migrate` owns schema `admin`; `start` warns on a zero-user
/// boot (the first I/O).
#[derive(Default)]
pub struct Admin {
    deps: OnceLock<Deps>,
    /// Created during wiring, shared with the router, and retained here so lifecycle
    /// `start` can launch its idle-bucket reaper only after every fallible startup
    /// check has succeeded.
    login_limiter: OnceLock<Arc<httpmw::IpLimiter>>,
    /// Owned lifecycle task: `start` installs exactly one handle; `stop` takes, aborts,
    /// and awaits it, leaving the same module instance restartable after normal teardown
    /// or a later module's start-unwind.
    login_reaper: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The expired-row sweep ([`sweep`]), owned from `start` to `stop`.
    expiry_sweep: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Created in `init` and shared with the router; `start` installs its sources.
    engine: OnceLock<Arc<engine::Engine>>,
    /// The manifest refresh task and its stop signal, owned from `start` to `stop`.
    manifest_refresh: Mutex<Option<(tokio::sync::watch::Sender<bool>, tokio::task::JoinHandle<()>)>>,
}

/// Phase-1 captures, shared into the [`AdminState`] built at `init`.
struct Deps {
    pool: PgPool,
    bus: Arc<Bus>,
}

impl Admin {
    pub fn new() -> Self {
        Admin::default()
    }

    fn deps(&self) -> anyhow::Result<&Deps> {
        self.deps
            .get()
            .ok_or_else(|| anyhow::anyhow!("admin.register must run before this phase"))
    }

    fn start_login_reaper(&self) -> anyhow::Result<()> {
        let login_limiter = self
            .login_limiter
            .get()
            .ok_or_else(|| anyhow::anyhow!("admin.init must run before start"))?;
        let mut reaper = self
            .login_reaper
            .lock()
            .map_err(|_| anyhow::anyhow!("admin login reaper lock poisoned"))?;
        if reaper.is_none() {
            *reaper = Some(login_limiter.spawn_eviction_task());
        }
        Ok(())
    }

    async fn stop_login_reaper(&self) -> anyhow::Result<()> {
        let reaper = self
            .login_reaper
            .lock()
            .map_err(|_| anyhow::anyhow!("admin login reaper lock poisoned"))?
            .take();
        let Some(reaper) = reaper else {
            return Ok(());
        };
        reaper.abort();
        match reaper.await {
            Ok(()) => Ok(()),
            Err(error) if error.is_cancelled() => Ok(()),
            Err(error) => Err(anyhow::anyhow!("admin login reaper failed: {error}")),
        }
    }

    fn start_expiry_sweep(&self, pool: PgPool) {
        let mut sweep = self.expiry_sweep.lock().unwrap_or_else(|e| e.into_inner());
        if sweep.is_none() {
            *sweep = Some(sweep::spawn(pool));
        }
    }

    async fn stop_expiry_sweep(&self) {
        let task = self.expiry_sweep.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    fn start_manifest_refresh(&self, engine: Arc<engine::Engine>) {
        let mut refresh = self.manifest_refresh.lock().unwrap_or_else(|e| e.into_inner());
        if refresh.is_none() {
            let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
            *refresh = Some((stop_tx, engine::manifests::spawn_refresh(engine, stop_rx)));
        }
    }

    async fn stop_manifest_refresh(&self) {
        let refresh = self.manifest_refresh.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some((stop_tx, mut task)) = refresh else {
            return;
        };
        let _ = stop_tx.send(true);
        if tokio::time::timeout(engine::manifests::STOP_GRACE, &mut task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

#[async_trait::async_trait]
impl Module for Admin {
    fn name(&self) -> &str {
        "admin"
    }

    /// Phase 1: captures the shared pool + bus. The admin now OWNS state (schema
    /// `admin`), so a process hosting it must be DB-backed.
    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("admin requires a DB pool (schema admin)"))?
            .clone();
        self.deps
            .set(Deps {
                pool,
                bus: ctx.bus().clone(),
            })
            .map_err(|_| anyhow::anyhow!("admin.register ran twice"))?;
        Ok(())
    }

    /// Creates this module's own schema (users / login_attempts / sessions / reveals /
    /// forms). Idempotent; the users part is the same one [`migrate_users`] runs.
    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("admin requires a DB pool (schema admin)"))?;
        users_ddl(Ddl::new(pool))
            .sql(LOGIN_ATTEMPTS_DDL)
            .index(
                "admin.admin_login_attempts_updated_idx",
                "CREATE INDEX admin_login_attempts_updated_idx ON admin.login_attempts(updated_at)",
            )
            .sql(SESSIONS_DDL)
            .index(
                "admin.admin_sessions_expires_idx",
                "CREATE INDEX admin_sessions_expires_idx ON admin.sessions(expires_at)",
            )
            .sql(REVEALS_DDL)
            .index(
                "admin.admin_reveals_created_idx",
                "CREATE INDEX admin_reveals_created_idx ON admin.reveals(created_at)",
            )
            .sql(FORMS_DDL)
            .index(
                "admin.forms_expires_at",
                "CREATE INDEX forms_expires_at ON admin.forms (expires_at)",
            )
            .run()
            .await
    }

    /// Wiring only, no I/O: compiles the templates, reads the dev knobs
    /// (`ADMIN_OPEN`, `ADMIN_COOKIE_SECURE` — explicit opt-outs, loud warns) and the
    /// trusted-proxy set (`TRUSTED_PROXY_CIDRS`, same helpers the app-level rate
    /// limiter uses), and mounts the `/admin` routes with the security-headers layer
    /// applied to THIS router only. Session/user reads happen per request in the
    /// handlers, never here.
    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let deps = self.deps()?;
        let env = render::env()?;

        let open = admin_open_explicitly_on();
        if open {
            tracing::warn!(
                "admin portal is UNAUTHENTICATED (ADMIN_OPEN=1) — sessions AND CSRF disabled; intended for local use only"
            );
        }
        let deployment = deployment_from_env();
        let cookie_secure = cookie_secure_on();
        if !cookie_secure {
            tracing::warn!(
                "admin session cookie is NOT Secure (ADMIN_COOKIE_SECURE=0) — dev/proof opt-out, never production"
            );
        }
        let trusted = httpmw::parse_cidrs(&std::env::var("TRUSTED_PROXY_CIDRS").unwrap_or_default())
            .map_err(|e| anyhow::anyhow!("admin: parse TRUSTED_PROXY_CIDRS: {e}"))?;

        let login_limiter = httpmw::IpLimiter::new("admin_login", 5.0, 20);
        self.login_limiter
            .set(login_limiter.clone())
            .map_err(|_| anyhow::anyhow!("admin.init ran twice"))?;

        let state = Arc::new(AdminState {
            env,
            pool: deps.pool.clone(),
            bus: deps.bus.clone(),
            open,
            cookie_secure,
            deployment,
            trusted,
            login_slots: Arc::new(Semaphore::new(32)),
            argon_permits: Arc::new(Semaphore::new(2)),
            login_limiter,
            login_attempt_gc_requests: AtomicU64::new(0),
            verifier: Arc::new(ArgonVerifier),
        });
        let engine = Arc::new(engine::Engine::new());
        self.engine
            .set(engine.clone())
            .map_err(|_| anyhow::anyhow!("admin.init ran twice"))?;
        let portal: Arc<dyn controlplane::Provider> = Arc::new(portal_provider::PortalProvider);
        let events: Arc<dyn controlplane::Provider> = Arc::new(events_provider::EventsProvider::new(deps.pool.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, portal);
        ctx.contribute(controlplane::PROVIDER_SLOT, events);
        ctx.mount(router(state.clone()));
        ctx.mount(routes::router(routes::Portal { st: state, engine }));
        Ok(())
    }

    /// First I/O: a zero-user table is a WARNED boot (the operator runs
    /// `adminctl create-user`), never a startup failure — the old
    /// `ADMIN_USER` fail-closed env gate is gone. Also forces the argon2
    /// `DUMMY_HASH` LazyLock on a `spawn_blocking` thread (#8: first I/O/CPU
    /// belongs here), so the first unknown-user login never pays the 64 MiB
    /// argon2id init cost on an async Tokio worker.
    async fn start(&self, ctx: &Context) -> anyhow::Result<()> {
        let engine = self
            .engine
            .get()
            .ok_or_else(|| anyhow::anyhow!("admin.init must run before start"))?
            .clone();
        let (sources, local) = engine::sources::collect(ctx).await;
        engine.install(engine::manifests::Snapshot::seeded(sources, local));

        tokio::task::spawn_blocking(|| {
            std::sync::LazyLock::force(&DUMMY_HASH);
        })
        .await?;

        let deps = self.deps()?;
        let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM admin.users")
            .fetch_one(&deps.pool)
            .await?;
        if n == 0 {
            tracing::warn!(
                "admin: no admin users exist — create one with `adminctl create-user <name> --role admin` (an installer's --admin flag runs it); every login will fail until then"
            );
        }

        // Keep these LAST: the module owns the spawned tasks until `stop`, while an error
        // in this module's own `start` is not followed by `stop`. A later module's start
        // failure does stop this successfully-started prefix, aborting the tasks below.
        self.start_login_reaper()?;
        self.start_manifest_refresh(engine);
        self.start_expiry_sweep(deps.pool.clone());
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        self.stop_expiry_sweep().await;
        self.stop_manifest_refresh().await;
        self.stop_login_reaper().await
    }
}

/// `true` only when `ADMIN_OPEN` is EXPLICITLY set truthy (`1`/`true`/`on`,
/// case-insensitive). Unset is `false` — an unauthenticated admin portal is a
/// trust decision, so this follows the explicit-only convention (apikeys'
/// `dev_seed_explicitly_on`, gateway's `dev_verifier_on`, gated by `GATEWAY_DEV_VERIFIER`), NOT a default-open.
fn admin_open_explicitly_on() -> bool {
    matches!(
        std::env::var("ADMIN_OPEN"),
        Ok(v) if v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on")
    )
}

/// The startup read of `ADMIN_DEPLOYMENT_NAME`, the one place the variable name is spelled.
fn deployment_from_env() -> Option<String> {
    deployment_name(std::env::var("ADMIN_DEPLOYMENT_NAME").ok())
}

/// The deployment name from `ADMIN_DEPLOYMENT_NAME`: trimmed, blank or unset is `None`.
fn deployment_name(raw: Option<String>) -> Option<String> {
    raw.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// The dashboard subtitle: the deployment name and the workspace version.
fn dashboard_subtitle(deployment: Option<&str>) -> String {
    format!("{} · Swarog {}", deployment.unwrap_or("—"), env!("CARGO_PKG_VERSION"))
}

/// The cookie `Secure` flag: ON unless `ADMIN_COOKIE_SECURE` is EXPLICITLY set
/// falsy (`0`/`false`/`off`, case-insensitive) — a fail-closed dev knob (the proof
/// scripts run over plain http, whose clients refuse Secure cookies).
fn cookie_secure_on() -> bool {
    !matches!(
        std::env::var("ADMIN_COOKIE_SECURE"),
        Ok(v) if v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off")
    )
}

// ============================================================================
// Tests. Pure helpers run with no DB; the session/lockout/CSRF/durable-emit matrix
// targets the local Postgres (the test DB) through `testdb`, which FAILS the run when it
// is unreachable.
// ============================================================================
#[cfg(test)]
mod golden_tests;
#[cfg(test)]
mod tests;
