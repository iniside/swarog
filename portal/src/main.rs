//! The Lore portal: a server-rendered web front (a backend for the browser) where a
//! signed-in user browses the Lore repositories they may read. A standalone binary outside
//! Swarog's fleets: it reaches Swarog only over the public OIDC endpoints and loreserver
//! only over gRPC, and depends on no workspace crate but `lore-wire` (archcheck rule 24).
//! The browser never holds a token; pages are minijinja templates rendered here.

mod assets;
mod auth;
mod config;
mod limiter;
mod lore;
mod session;
mod views;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::State;
use axum::Extension;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{middleware, Router};

use crate::auth::{Issuer, Timeouts};
use crate::config::Config;
use crate::limiter::Limiter;
use crate::lore::Lore;
use crate::session::{Capped, PreLogin, Session, MAX_LOGINS, MAX_SESSIONS};
use crate::views::{User, Views};

/// What every handler shares: the configuration read once at startup, the templates, the
/// issuer client, the loreserver client, the sign-in limiter, the sign-ins in flight and the sessions.
pub(crate) struct Portal {
    pub(crate) config: Config,
    pub(crate) views: Views,
    pub(crate) issuer: Issuer,
    pub(crate) lore: Lore,
    pub(crate) login_limiter: Limiter,
    pub(crate) logins: Capped<PreLogin>,
    pub(crate) sessions: Capped<Arc<Session>>,
}

impl Portal {
    pub(crate) fn new(config: Config, timeouts: Timeouts) -> anyhow::Result<Self> {
        let lore = Lore::new(&config.lore_grpc_url, config.lore_grpc_ca_file.as_deref(), timeouts)?;
        let views = Views::new(config.deployment_name.as_deref())?;
        Ok(Portal {
            config,
            views,
            issuer: Issuer::new(timeouts)?,
            lore,
            login_limiter: Limiter::login(),
            logins: Capped::new(MAX_LOGINS),
            sessions: Capped::new(MAX_SESSIONS),
        })
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt::init();
    let config = Config::from_env()?;
    if !config.cookie_secure {
        tracing::warn!(
            "{} turns off the Secure cookie flag: the session cookie travels over plain HTTP; \
             use it for local development only",
            config::COOKIE_SECURE
        );
    }
    let listen = config.listen;
    let portal = Arc::new(Portal::new(config, Timeouts::DEFAULT)?);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!("portal listening on {listen}");
    // The peer address is the sign-in limiter's client IP unless a trusted proxy names another.
    let app = router(portal).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app).with_graceful_shutdown(stop_signal()).await?;
    tracing::info!("portal stopped");
    Ok(())
}

/// Every route the portal serves.
pub(crate) fn router(portal: Arc<Portal>) -> Router {
    let signed_in = Router::new()
        .route("/", get(home))
        .route_layer(middleware::from_fn_with_state(portal.clone(), auth::routes::require_session));
    Router::new()
        .route("/healthz", get(healthz))
        .merge(signed_in)
        .merge(auth::routes::routes())
        .merge(assets::routes())
        .with_state(portal)
}

/// Liveness: the process serves requests. It checks neither the issuer nor loreserver.
async fn healthz() -> &'static str {
    "ok"
}

/// The page shell with no content yet.
async fn home(State(portal): State<Arc<Portal>>, Extension(session): Extension<Arc<Session>>) -> Response {
    match portal.views.shell("Repositories", Some(&User::new(&session.handle, &session.csrf))) {
        Ok(page) => Html(page).into_response(),
        Err(error) => {
            tracing::error!("render the shell: {error:#}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Resolves on Ctrl-C, or on SIGTERM on Unix; axum then finishes the open requests.
async fn stop_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!("listen for Ctrl-C: {error}");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                term.recv().await;
            }
            Err(error) => {
                tracing::error!("listen for SIGTERM: {error}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

#[cfg(test)]
mod fake_issuer;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
