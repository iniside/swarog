//! Pinning from the pages: `POST /r/{id}/pin` (the repository head's Pin form) sends `lorehub.pin` and
//! `POST /r/{id}/unpin` (the head's Unpin form, a home pinned row's) `lorehub.unpin`, on the session's token, then go
//! back to the page they came from as the lock forms do ([`crate::lock_release`]). A form checks the session's CSRF
//! token before any call; a call that fails answers the browse error page of its class.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};
use serde::Deserialize;

use crate::browse_pages::failed;
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::manage_pages::csrf_ok;
use crate::session::Session;
use crate::Portal;

/// The signed-in pin routes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/pin", post(pin))
        .route("/r/{id}/unpin", post(unpin))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PinForm {
    csrf: Option<String>,
    /// The page the form was on.
    back: String,
}

/// Whether `back` is a page a pin form, or the sign-in after a form sent without a live session, may go back to: the
/// home (`/`) or the repository's page at `base` (`/r/<hex>`), each with any query; printable ASCII alone, as a
/// `Location` carries it.
pub(crate) fn is_back(back: &str, base: &str) -> bool {
    let on = |page: &str| back == page || back.strip_prefix(page).is_some_and(|rest| rest.starts_with('?'));
    (on("/") || on(base)) && back.bytes().all(|byte| byte.is_ascii_graphic())
}

/// The browse error page class of a failed pin call: NotFound (no `read`, no such repository, or a pin past the
/// caller's deletion) stays Not found, an unreachable gateway is the retry page, anything else (a refusal past the pin
/// limit among them) the error page.
pub(crate) fn browse_error(error: OpError) -> BrowseError {
    match error {
        OpError::NotFound => BrowseError::NotFound,
        OpError::Unavailable(why) => BrowseError::Unavailable(why),
        error => BrowseError::Failed(error.to_string()),
    }
}

async fn pin(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<PinForm>,
) -> Response {
    act(true, &portal, &session, &id, form).await
}

async fn unpin(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<PinForm>,
) -> Response {
    act(false, &portal, &session, &id, form).await
}

/// Pins (`pin`) or unpins repository `id` and goes back to the form's page, the repository's page when that is not
/// one [`is_back`] allows.
async fn act(pin: bool, portal: &Portal, session: &Session, id: &str, form: PinForm) -> Response {
    let verb = if pin { "pin" } else { "unpin" };
    if !csrf_ok(session, form.csrf.as_deref()) {
        tracing::warn!("a {verb} refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(repository) = RepositoryId::parse(id) else {
        return failed(portal, Some(session), &BrowseError::NotFound).await;
    };
    let base = format!("/r/{}", repository.hex());
    let back = if is_back(&form.back, &base) {
        form.back.as_str()
    } else {
        base.as_str()
    };
    let token = session.login.lock().await.access_token.clone();
    let sent = if pin {
        portal.gateway.pin(&token, &repository).await
    } else {
        portal.gateway.unpin(&token, &repository).await
    };
    match sent {
        Ok(()) => Redirect::to(back).into_response(),
        Err(error) => {
            tracing::warn!("the {verb} of repository {} did not happen: {error}", repository.hex());
            failed(portal, Some(session), &browse_error(error)).await
        }
    }
}

#[cfg(test)]
#[path = "pin_pages_tests.rs"]
mod tests;
