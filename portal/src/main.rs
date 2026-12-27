//! The Lore portal: a server-rendered web front (a backend for the browser) where a
//! signed-in user browses the Lore repositories they may read. A standalone binary outside
//! Swarog's fleets: it reaches Swarog only over the public OIDC endpoints and the gateway's lorehub
//! user ops (JSON over HTTP), and loreserver only over gRPC, and depends on no workspace crate
//! but `lore-wire` and shared/ crates (`lorefragment`; archcheck rule 24).
//! The browser never holds a token; pages are minijinja templates rendered here.

mod about;
mod agents_pages;
mod assets;
mod auth;
mod branch_names;
mod branch_switch;
mod browse_pages;
mod change_summary;
mod checks;
mod compare_pages;
mod config;
mod confirm_dialog;
#[cfg(test)]
mod confirm_dialog_tests;
mod connection;
mod cursor_trail;
mod diff_images;
mod edit_action;
mod explore_pages;
mod file_highlight;
mod file_range;
mod file_types;
mod gateway;
mod history_pages;
mod home_pages;
mod languages;
mod limiter;
mod limits;
mod line_ends;
mod lock_release;
mod lock_rows;
mod locks_pages;
mod lore;
mod manage_pages;
mod mark_pages;
mod markdown;
mod media;
mod merge_action;
mod merge_box;
mod merge_request_base;
mod merge_request_drafts;
mod merge_request_files;
mod merge_request_forms;
mod merge_request_merge;
mod merge_request_new;
mod merge_request_offers;
mod merge_request_pages;
mod merge_request_panel;
mod merge_request_review;
mod merge_request_revisions;
mod merge_request_threads;
mod merge_request_timeline;
mod merge_request_update;
mod notifications_pages;
mod pages;
mod pages_branches;
mod pages_diff;
mod pages_file;
mod pages_history;
mod pin_pages;
mod profile_pages;
mod read_budget;
mod reasons;
mod repository_names;
mod request_id;
mod review_pages;
mod revision_comments;
mod session;
mod shell;
mod source_branch;
mod tracker_docs_pages;
mod tracker_duplicates_pages;
mod tracker_item_detail;
mod tracker_items_pages;
mod tracker_items_query;
mod tracker_milestone_forms;
mod tracker_milestone_groups;
mod tracker_milestone_pages;
mod tracker_pages;
mod tracker_plan_edit_pages;
mod tracker_roadmap_detail;
mod tracker_roadmap_forms;
mod tracker_roadmap_pages;
mod tracker_settings_pages;
mod tracker_views_pages;
mod transfers;
mod update_action;
mod views;
mod visitor;
mod webhooks_pages;

use std::future::{Future, IntoFuture as _};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::Request;
use axum::http::{header, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use axum::{middleware, Router};

use crate::auth::public::PublicTokens;
use crate::auth::{Issuer, Timeouts};
use crate::browse_pages::edit::LoneForms;
use crate::browse_pages::transfer::{self, Found, MAX_ADDRESSES};
use crate::config::Config;
use crate::connection::{Connections, Peer};
use crate::gateway::Gateway;
use crate::languages::Languages;
use crate::limiter::Limiter;
use crate::lore::Lore;
use crate::session::{Capped, PreLogin, Session, MAX_LOGINS, MAX_SESSIONS};
use crate::transfers::{Limits, Slots};
use crate::views::Views;

/// What every handler shares: the configuration read once at startup, the templates, the
/// issuer client, the loreserver client, the gateway client, the sign-in limiter, the anonymous visitors' limiter, the
/// sign-ins in flight, the sessions, the anonymous client's tokens, the language scans, the running file
/// transfers and the addresses they read.
pub(crate) struct Portal {
    pub(crate) config: Config,
    pub(crate) views: Views,
    pub(crate) issuer: Issuer,
    pub(crate) lore: Lore,
    pub(crate) gateway: Gateway,
    pub(crate) login_limiter: Limiter,
    /// Its own buckets, so browsing without a session never spends the sign-in limit.
    pub(crate) anonymous_limiter: Limiter,
    /// Its own buckets, so the pictures of a page never spend the page limit.
    pub(crate) media_limiter: Limiter,
    pub(crate) lone_forms: LoneForms,
    pub(crate) logins: Capped<PreLogin>,
    pub(crate) sessions: Capped<Arc<Session>>,
    pub(crate) public_tokens: PublicTokens,
    /// The language scans of repository pages and their results.
    pub(crate) languages: Languages,
    /// The places of the running file transfers.
    pub(crate) transfers: Arc<Slots>,
    /// The places of the images pages show, apart from the transfers'.
    pub(crate) images: Arc<Slots>,
    /// The content addresses of the paths served lately, for a player's many ranges of one file.
    pub(crate) addresses: Capped<Found>,
}

impl Portal {
    pub(crate) fn new(config: Config, timeouts: Timeouts) -> anyhow::Result<Self> {
        let lore = Lore::new(&config.lore_grpc_url, config.lore_grpc_ca_file.as_deref(), timeouts)?;
        let views = Views::new(config.deployment_name.as_deref())?;
        let gateway = Gateway::new(&config, timeouts)?;
        Ok(Portal {
            config,
            views,
            issuer: Issuer::new(timeouts)?,
            lore,
            gateway,
            login_limiter: Limiter::login(),
            anonymous_limiter: Limiter::login(),
            media_limiter: Limiter::media(),
            lone_forms: LoneForms::default(),
            logins: Capped::new(MAX_LOGINS),
            sessions: Capped::new(MAX_SESSIONS),
            public_tokens: PublicTokens::default(),
            languages: Languages::default(),
            transfers: Slots::new(Limits::TRANSFERS),
            images: Slots::new(Limits::IMAGES),
            addresses: Capped::new(MAX_ADDRESSES),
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
    serve(listener, router(portal), stop_signal(), STOP_GRACE).await?;
    tracing::info!("portal stopped");
    Ok(())
}

/// How long a stopping portal waits for the open requests, the running transfers among them; the rest are cut.
const STOP_GRACE: Duration = Duration::from_secs(30);

/// Serves `app` until `stop` and then the requests still open, for `grace` at most. The peer address each request
/// carries is the limiters' client IP unless a trusted proxy names another.
async fn serve(
    listener: tokio::net::TcpListener,
    app: Router,
    stop: impl Future<Output = ()> + Send + 'static,
    grace: Duration,
) -> std::io::Result<()> {
    let app = app
        .layer(middleware::map_request(connection::unpack))
        .into_make_service_with_connect_info::<Peer>();
    let (stopping, stopped) = tokio::sync::oneshot::channel::<()>();
    let served = axum::serve(Connections(listener), app).with_graceful_shutdown(async move {
        stop.await;
        drop(stopping);
    });
    let late = async {
        let _ = stopped.await;
        tokio::time::sleep(grace).await;
    };
    tokio::select! {
        served = served.into_future() => served,
        () = late => {
            tracing::warn!("requests still open after {grace:?} are cut");
            Ok(())
        }
    }
}

/// `routes` with the shell counts started inside the session layer added after it ([`shell::counting`]).
fn counted(routes: Router<Arc<Portal>>, portal: &Arc<Portal>) -> Router<Arc<Portal>> {
    routes.route_layer(middleware::from_fn_with_state(portal.clone(), shell::counting))
}

/// Every route the portal serves.
pub(crate) fn router(portal: Arc<Portal>) -> Router {
    // With an anonymous client the browse pages also serve visitors without a session.
    let browse = counted(browse_pages::routes(), &portal).merge(transfer::routes());
    let browse = match portal.config.public_client {
        Some(_) => browse.route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::optional_session,
        )),
        None => browse.route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::require_session,
        )),
    };
    let media = match portal.config.public_client {
        Some(_) => transfer::media_routes().route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::optional_media_session,
        )),
        None => transfer::media_routes().route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::require_session,
        )),
    };
    let locks_public = match portal.config.public_client {
        Some(_) => counted(locks_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::optional_session,
        )),
        None => counted(locks_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::require_session,
        )),
    };
    let merge_request_public = match portal.config.public_client {
        Some(_) => counted(merge_request_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::optional_session,
        )),
        None => counted(merge_request_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::require_session,
        )),
    };
    let review_public = match portal.config.public_client {
        Some(_) => counted(review_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::optional_session,
        )),
        None => counted(review_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::require_session,
        )),
    };
    let merge_request_subpages_public = match portal.config.public_client {
        Some(_) => counted(
            merge_request_revisions::public_routes().merge(merge_request_files::public_routes()),
            &portal,
        )
        .route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::optional_session,
        )),
        None => counted(
            merge_request_revisions::public_routes().merge(merge_request_files::public_routes()),
            &portal,
        )
        .route_layer(middleware::from_fn_with_state(
            portal.clone(),
            auth::routes::require_session,
        )),
    };
    Router::new()
        .route("/healthz", get(healthz))
        .merge(browse)
        .merge(media)
        .merge(
            counted(tracker_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::optional_session,
            )),
        )
        .merge(
            counted(tracker_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(tracker_items_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::optional_session,
            )),
        )
        .merge(
            counted(tracker_items_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(tracker_item_detail::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::optional_session,
            )),
        )
        .merge(
            counted(tracker_item_detail::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(tracker_settings_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(tracker_duplicates_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(webhooks_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(tracker_docs_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::optional_session,
            )),
        )
        .merge(
            counted(tracker_docs_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(tracker_roadmap_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::optional_session,
            )),
        )
        .merge(
            counted(tracker_roadmap_detail::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::optional_session,
            )),
        )
        .merge(
            counted(tracker_milestone_pages::public_routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::optional_session,
            )),
        )
        .merge(
            counted(tracker_milestone_forms::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(tracker_roadmap_forms::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(tracker_plan_edit_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(manage_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(review_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(revision_comments::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(history_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(merge_request_public)
        .merge(review_public)
        .merge(
            counted(merge_request_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(merge_request_subpages_public)
        .merge(
            counted(merge_request_files::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(compare_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(merge_request_new::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(browse_pages::edit::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session_or_form,
            )),
        )
        .merge(locks_public)
        .merge(
            counted(locks_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(mark_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(pin_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(notifications_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(agents_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(
            counted(profile_pages::routes(), &portal).route_layer(middleware::from_fn_with_state(
                portal.clone(),
                auth::routes::require_session,
            )),
        )
        .merge(auth::routes::routes())
        .merge(assets::routes())
        .layer(middleware::from_fn_with_state(portal.clone(), visitor::scope))
        .layer(middleware::from_fn(security_headers))
        .layer(middleware::from_fn(access_log))
        // Outermost, so the access log line is inside the request's span.
        .layer(middleware::from_fn(request_id::tag))
        .with_state(portal)
}

/// The Content-Security-Policy of every response whose route set none (D12 Q20), the least the pages need:
/// - `default-src 'self'`: fetches, fonts, frames and whatever is not named below come from the
///   portal only;
/// - `script-src 'self'`: the portal's own scripts (`/assets/boot.js`, the model viewer); no inline
///   script or event-handler attribute runs, so markup a README, a file name or a commit message smuggles in cannot run script;
/// - `style-src 'self' 'unsafe-inline'`: the two stylesheets, the templates' `<style>` blocks and
///   `style` attributes (the mockups' markup) and the account-menu style `boot.js` adds;
/// - `img-src 'self' https:`: a README's images on other HTTPS hosts (their sources are not
///   rewritten); `data:` stays out, the README renderer neutralises it anyway;
/// - `object-src 'none'`, `base-uri 'none'`, `frame-ancestors 'none'`: no plugin, no `<base>`
///   re-rooting relative links, no page framed by another site.
///
/// `form-action` is left unset: the sign-in form posts to `/login`, which redirects to the issuer,
/// and browsers hold a form's redirects to `form-action` too.
const CONTENT_SECURITY_POLICY: &str = concat!(
    "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' https:; ",
    "object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
);

/// Logs every request: method, path (never the query, which carries the sign-in code), status
/// and time taken, so a page that went wrong can be found in the journal.
async fn access_log(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    let status = response.status();
    let ms = started.elapsed().as_millis();
    if status.is_server_error() || status.is_client_error() {
        tracing::warn!("{method} {path} answered {status} in {ms} ms");
    } else {
        tracing::info!("{method} {path} answered {status} in {ms} ms");
    }
    response
}

/// Sets `Referrer-Policy: same-origin` (a link out of the portal does not carry a repository's
/// path) on every response, and the Content-Security-Policy on each that has none: pages, state pages, sign-in,
/// redirects, assets and the router's own 404. The media route sets a stricter one ([`media::policy`]).
async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(CONTENT_SECURITY_POLICY));
    response
}

/// Liveness: the process serves requests. It checks neither the issuer nor loreserver.
async fn healthz() -> &'static str {
    "ok"
}

/// Resolves on Ctrl-C, or on SIGTERM on Unix.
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
mod fake_gateway;
#[cfg(test)]
mod fake_issuer;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
#[cfg(test)]
mod viewer_tests;
