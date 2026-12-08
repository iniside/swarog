//! The Lore portal: a server-rendered web front (a backend for the browser) where a
//! signed-in user browses the Lore repositories they may read. A standalone binary outside
//! Swarog's fleets: it reaches Swarog only over the public OIDC endpoints and loreserver
//! only over gRPC, and depends on no workspace crate but `lore-wire` (archcheck rule 24).
//! The browser never holds a token; pages are minijinja templates rendered here.

mod assets;
mod config;
mod views;

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::config::Config;
use crate::views::Views;

/// What every handler shares: the configuration read once at startup and the templates.
pub(crate) struct Portal {
    #[expect(dead_code, reason = "the sign-in and the Lore client read it")]
    pub(crate) config: Config,
    pub(crate) views: Views,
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
    let portal = Arc::new(Portal { config, views: Views::new()? });
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!("portal listening on {listen}");
    axum::serve(listener, router(portal)).with_graceful_shutdown(stop_signal()).await?;
    tracing::info!("portal stopped");
    Ok(())
}

/// Every route the portal serves.
pub(crate) fn router(portal: Arc<Portal>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/", get(home))
        .merge(assets::routes())
        .with_state(portal)
}

/// Liveness: the process serves requests. It checks neither the issuer nor loreserver.
async fn healthz() -> &'static str {
    "ok"
}

/// The page shell with no content yet.
async fn home(State(portal): State<Arc<Portal>>) -> Response {
    match portal.views.shell("Repositories") {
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
#[path = "tests.rs"]
mod tests;
