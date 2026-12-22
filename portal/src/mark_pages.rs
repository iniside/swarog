//! Starring and watching from the repository head: `POST /r/{id}/star` sends `lorehub.setStar` and
//! `POST /r/{id}/watch` `lorehub.setWatch`, with the state the form asks for (so a second click or a stale page changes
//! nothing), on the session's token, then go back to the page they came from as the pin forms do
//! ([`crate::pin_pages`]). A form checks the session's CSRF token before any call.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};
use serde::Deserialize;

use crate::browse_pages::failed;
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::manage_pages::csrf_ok;
use crate::pin_pages::{browse_error, is_back};
use crate::session::Session;
use crate::Portal;

/// The signed-in mark routes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/star", post(star))
        .route("/r/{id}/watch", post(watch))
}

#[derive(Deserialize)]
struct StarForm {
    csrf: Option<String>,
    #[serde(default)]
    back: String,
    starred: bool,
}

#[derive(Deserialize)]
struct WatchForm {
    csrf: Option<String>,
    #[serde(default)]
    back: String,
    watching: bool,
}

/// Which of the two marks a form sets.
#[derive(Clone, Copy)]
enum Mark {
    Star,
    Watch,
}

async fn star(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<StarForm>,
) -> Response {
    let sent = Sent {
        csrf: form.csrf,
        back: form.back,
        on: form.starred,
    };
    set(Mark::Star, &portal, &session, &id, sent).await
}

async fn watch(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<WatchForm>,
) -> Response {
    let sent = Sent {
        csrf: form.csrf,
        back: form.back,
        on: form.watching,
    };
    set(Mark::Watch, &portal, &session, &id, sent).await
}

/// What either form sends.
struct Sent {
    csrf: Option<String>,
    back: String,
    /// The wanted state.
    on: bool,
}

/// Sets `mark` of repository `id` as the form asks and goes back to its page, the repository's page when that is not
/// one [`is_back`] allows.
async fn set(mark: Mark, portal: &Portal, session: &Session, id: &str, sent: Sent) -> Response {
    let verb = match mark {
        Mark::Star => "star",
        Mark::Watch => "watch",
    };
    if !csrf_ok(session, sent.csrf.as_deref()) {
        tracing::warn!("a {verb} refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(repository) = RepositoryId::parse(id) else {
        return failed(portal, Some(session), &BrowseError::NotFound).await;
    };
    let base = format!("/r/{}", repository.hex());
    let back = if is_back(&sent.back, &base) {
        sent.back.as_str()
    } else {
        base.as_str()
    };
    let token = session.login.lock().await.access_token.clone();
    let done = match mark {
        Mark::Star => portal.gateway.set_star(&token, &repository, sent.on).await,
        Mark::Watch => portal.gateway.set_watch(&token, &repository, sent.on).await,
    };
    match done {
        Ok(()) => Redirect::to(back).into_response(),
        Err(error) => {
            tracing::warn!("the {verb} of repository {} was not set: {error}", repository.hex());
            failed(portal, Some(session), &browse_error(error)).await
        }
    }
}

#[cfg(test)]
#[path = "mark_pages_tests.rs"]
mod tests;
