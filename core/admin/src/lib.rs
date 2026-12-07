//! `admin` — the GameOps admin module: the operator identity, sessions and login.
//!
//! ## GameOps identity (session auth — replaces the old Basic-auth gate)
//!
//! The module owns schema **`admin`**: `admin.users` (argon2id PHC hashes, minted by
//! the `adminctl` operator CLI — [`migrate_users`] is `pub` so the CLI creates the
//! SAME table), `admin.sessions` (opaque token + per-session CSRF token, 12h TTL, cookie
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
//! `GET /admin/assets/{tokens.css,bundle.css,portal.css,admin.js,htmx.min.js}` (ungated),
//! `GET|POST /admin/login`, `POST /admin/logout`, and the control-plane portal in
//! [`routes`]: `GET /admin`, `/admin/p/{module}/{page}`, `/admin/e/{kind}/{id}`,
//! `/admin/_panel/{module}/{contribution}`, `/admin/_menu/{kind}/{id}`, `/admin/_search`,
//! `GET|POST /admin/_action/{module}/{action}`.

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

use axum::http::header;
#[cfg(test)]
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use bus::Bus;
use lifecycle::{Context, Ddl, Module};
use sqlx::PgPool;
use tokio::sync::Semaphore;

pub mod conformance;
mod drawn_orders;
mod engine;
mod events_provider;
mod fakes;
mod identity;
mod password;
mod portal_provider;
mod render;
mod routes;
mod session;
pub use drawn_orders::drawn_orders;
pub use identity::{normalize_username, parse_role, role_name};
pub use password::{argon2_params_for_parity_test, hash_password, verify_password};
pub(crate) use password::{
    password_within_cap, username_within_cap, ArgonVerifier, DUMMY_HASH, PasswordVerifier,
};
#[cfg(test)]
pub(crate) use password::MAX_USERNAME_BYTES;
pub(crate) use session::{
    new_token, prune_expired_reveals, router, security_headers, see_other, AdminState, Authed,
    REVEAL_TTL,
};
#[cfg(test)]
pub(crate) use session::{backoff_secs, GENERIC_LOGIN_ERROR, SESSION_COOKIE, USER_LOCK_THRESHOLD};

const TOKENS_CSS: &str = include_str!("../../../UILayout/design-system/tokens.css");
const BUNDLE_CSS: &str = include_str!("../../../UILayout/design-system/components/bundle.css");
const PORTAL_CSS: &str = include_str!("portal.css");
const ADMIN_JS: &str = include_str!("admin.js");
/// Vendored, pinned htmx 2.0.4.
const HTMX_JS: &str = include_str!("htmx.min.js");

// ---------------------------------------------------------------------------
// Schema — owned by this module (migrate touches ONLY schema `admin`).
// ---------------------------------------------------------------------------

const SCHEMA_DDL: &str = "CREATE SCHEMA IF NOT EXISTS admin;";

/// The `admin.users` table. [`migrate_users`] applies it for `tools/adminctl`, so
/// the installer and the module share one table shape.
const USERS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.users (
	username   text PRIMARY KEY,
	pass_hash  text NOT NULL,
	role       text NOT NULL CHECK (role IN ('admin','operator','viewer')),
	created_at timestamptz NOT NULL DEFAULT now()
);"#;

/// Login-attempt bookkeeping (module-private table).
const LOGIN_ATTEMPTS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.login_attempts (
	subject      text PRIMARY KEY,   -- 'user:<name>' | 'ip:<addr>'
	fails        int  NOT NULL DEFAULT 0,
	locked_until timestamptz,
	updated_at   timestamptz NOT NULL DEFAULT now()
);"#;

/// Sessions (module-private table).
const SESSIONS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.sessions (
	token      text PRIMARY KEY,
	username   text NOT NULL REFERENCES admin.users(username) ON DELETE CASCADE,
	csrf_token text NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now(),
	expires_at timestamptz NOT NULL
);"#;

/// Show-once reveal redemption store. Shared Postgres, NOT process memory, so a
/// follow-up GET can LB-route to ANY replica.
const REVEALS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.reveals (
	token      text PRIMARY KEY,
	reveal     text NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now()
);"#;

/// Form instances and click claims (`engine::forms`): one row per rendered form or per
/// operator button, claimed by the submit that invokes it.
const FORMS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS admin.forms (
	id           text PRIMARY KEY,
	login        text NOT NULL,
	module       text NOT NULL,
	action       text NOT NULL,
	contribution text,
	entity_kind  text,
	entity_id    text,
	item         text,
	spec         jsonb NOT NULL,
	generation   bigint NOT NULL DEFAULT 0,
	incarnation  text NOT NULL,
	claimed_at   timestamptz,
	consumed_at  timestamptz,
	expires_at   timestamptz NOT NULL
);"#;

/// Adds schema `admin` and the `admin.users` table to `ddl` — the one definition
/// both [`Admin`]'s `migrate` and [`migrate_users`] run.
fn users_ddl(ddl: Ddl) -> Ddl {
    ddl.sql(SCHEMA_DDL).sql(USERS_DDL)
}

/// Creates schema `admin` and the `admin.users` table, for `tools/adminctl`, which
/// mints admin users on a database no module has booted against. Runs through the
/// same [`Ddl`] runner (and its DDL lock) as the module's `migrate`.
pub async fn migrate_users(pool: &PgPool) -> anyhow::Result<()> {
    users_ddl(Ddl::new(pool)).run().await
}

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
        if tokio::time::timeout(engine::manifests::STOP_GRACE, &mut task).await.is_err() {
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
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        self.stop_manifest_refresh().await;
        self.stop_login_reaper().await
    }
}

// ---------------------------------------------------------------------------
// Handlers: static assets
// ---------------------------------------------------------------------------

const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "application/javascript; charset=utf-8";

/// An embedded asset, ungated: a static file leaks nothing, and the CSP requires scripts
/// to be same-origin files.
async fn asset(content_type: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type)], body).into_response()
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
mod tests;
#[cfg(test)]
mod golden_tests;
