//! The repository management routes, every one behind a signed-in session: the New repository page
//! and its create (`lore.create`), a repository's Settings tab and its delete (`lore.delete`). Each
//! POST carries the session's CSRF token, checked before anything is read or called; every rule is
//! the op's, the page only renders its answer.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::auth::routes::same;
use crate::browse_pages::{self, failed, page, user};
use crate::gateway::{OpError, Visibility};
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::pages::RepoView;
use crate::reasons::{MALFORMED_DESCRIPTION, MALFORMED_NAME, NAME_MISMATCH, NAME_TAKEN, PUBLIC_NOT_CONFIGURED};
use crate::session::Session;
use crate::views::User;
use crate::Portal;

/// `GET`/`POST /new`, `GET /r/{id}/settings` and `POST /r/{id}/delete`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/new", get(new_page).post(create))
        .route("/r/{id}/settings", get(settings))
        .route("/r/{id}/delete", axum::routing::post(delete))
}

/// One banner of the New repository page: `lead`, then `name` in mono, then `tail`.
#[derive(Serialize)]
struct Banner {
    class: &'static str,
    lead: &'static str,
    name: Option<String>,
    tail: String,
}

impl Banner {
    fn err(text: impl Into<String>) -> Banner {
        Banner { class: "err", lead: "", name: None, tail: text.into() }
    }
}

#[derive(Serialize)]
struct NewPage {
    title: &'static str,
    user: Option<User>,
    name: String,
    description: String,
    public: bool,
    banner: Option<Banner>,
}

#[derive(Serialize)]
struct SettingsPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    tab: &'static str,
    /// The caller holds `owner` there, which `lore.delete` needs: the danger zone is drawn.
    owns: bool,
    /// The delete form's error banner.
    error: Option<String>,
    /// The name the delete form was sent with.
    confirm: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewForm {
    csrf: Option<String>,
    name: String,
    description: String,
    visibility: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DeleteForm {
    csrf: Option<String>,
    confirm_name: String,
}

/// Whether `csrf` is the session's CSRF token.
fn csrf_ok(session: &Session, csrf: Option<&str>) -> bool {
    csrf.is_some_and(|csrf| same(csrf, &session.csrf))
}

async fn new_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
) -> Response {
    let model = NewPage {
        title: "New repository",
        user: user(session.as_deref()),
        name: String::new(),
        description: String::new(),
        public: false,
        banner: None,
    };
    page(&portal, "repo-new.html", &model)
}

/// The banner and status of a refused create; `None` for an error that is the error page.
fn create_refused(error: &OpError, name: &str) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Conflict(reason) if reason == NAME_TAKEN => {
            let banner = Banner {
                class: "err",
                lead: "A repository named ",
                name: Some(name.to_string()),
                tail: " already exists.".to_string(),
            };
            (StatusCode::CONFLICT, banner)
        }
        OpError::Invalid(reason) if reason == MALFORMED_NAME => {
            (StatusCode::BAD_REQUEST, Banner::err("Name may contain only lowercase letters, digits and dashes."))
        }
        OpError::Invalid(reason) if reason == MALFORMED_DESCRIPTION => {
            (StatusCode::BAD_REQUEST, Banner::err(MALFORMED_DESCRIPTION))
        }
        OpError::Invalid(reason) if reason == PUBLIC_NOT_CONFIGURED => {
            (StatusCode::BAD_REQUEST, Banner::err("Public repositories are not available on this server."))
        }
        OpError::Forbidden => (StatusCode::FORBIDDEN, Banner::err("You are not allowed to create repositories.")),
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err("Repository creation is unavailable right now. Try again later."),
        ),
        OpError::Conflict(_) | OpError::Invalid(_) | OpError::Unauthorized | OpError::NotFound | OpError::Failed(_) => {
            return None
        }
    })
}

/// Creates the repository the form names and goes to it; a refusal is the form again with its
/// banner and the values sent. A repository created but left private against the request, or
/// whose visibility is unknown, is the form with the warning naming it.
async fn create(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Form(form): Form<NewForm>,
) -> Response {
    let Some(session) = session else {
        return Redirect::to("/login").into_response();
    };
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("create refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let public = form.visibility == "public";
    let token = session.login.lock().await.access_token.clone();
    let (status, banner) = match portal.gateway.create(&token, &form.name, &form.description, public).await {
        Ok(created) if RepositoryId::parse(&created.id).is_none() => {
            let error = BrowseError::Failed(format!("lore.create answered the id {:?}", created.id));
            return failed(&portal, Some(&session), &error);
        }
        Ok(created) if !public || created.visibility == Visibility::Public => {
            return Redirect::to(&format!("/r/{}", created.id)).into_response();
        }
        Ok(created) => {
            tracing::warn!("repository {} was created but not public: {:?}", created.id, created.visibility);
            let tail = match created.visibility {
                Visibility::Unknown => " was created but its visibility is unknown. Check it in its Settings.",
                _ => " was created but could not be made public. It stays private. Change it in its Settings.",
            };
            let banner = Banner { class: "warn", lead: "Repository ", name: Some(created.name), tail: tail.to_string() };
            (StatusCode::OK, banner)
        }
        Err(error) => match create_refused(&error, &form.name) {
            Some(refused) => {
                tracing::warn!("create refused: {error}");
                refused
            }
            None => return failed(&portal, Some(&session), &BrowseError::from(error)),
        },
    };
    let model = NewPage {
        title: "New repository",
        user: user(Some(&session)),
        name: form.name,
        description: form.description,
        public,
        banner: Some(banner),
    };
    let mut response = page(&portal, "repo-new.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

/// The Settings tab of `id` with the delete form's `error` and `confirm` name, answered with
/// `status`; a caller without `admin` or `owner` there finds no such page.
async fn settings_page(
    portal: &Portal,
    session: &Session,
    id: &str,
    error: Option<String>,
    confirm: String,
    status: StatusCode,
) -> Response {
    let opened = match browse_pages::open(portal, Some(session), id).await {
        Ok(opened) => opened,
        Err(error) => return failed(portal, Some(session), &error),
    };
    if !opened.manages() {
        tracing::warn!("the Settings tab of {id} refused: the caller holds neither admin nor owner there");
        return failed(portal, Some(session), &BrowseError::NotFound);
    }
    let repo = opened.view(portal);
    let owns = opened.owns();
    let model = SettingsPage {
        title: format!("{} settings", repo.name),
        user: user(Some(session)),
        repo,
        tab: "settings",
        owns,
        error,
        confirm,
    };
    let mut response = page(portal, "repo-settings.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn settings(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
) -> Response {
    let Some(session) = session else {
        return Redirect::to("/login").into_response();
    };
    settings_page(&portal, &session, &id, None, String::new(), StatusCode::OK).await
}

/// Deletes repository `id` when the typed name is its name and goes back to the list; a refusal
/// is the Settings tab again with its banner.
async fn delete(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
    Form(form): Form<DeleteForm>,
) -> Response {
    let Some(session) = session else {
        return Redirect::to("/login").into_response();
    };
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("delete refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(repository) = RepositoryId::parse(&id) else {
        tracing::warn!("the repository id {id:?} in the URL is not a repository id");
        return failed(&portal, Some(&session), &BrowseError::NotFound);
    };
    let token = session.login.lock().await.access_token.clone();
    let (status, error) = match portal.gateway.delete(&token, &repository, &form.confirm_name).await {
        Ok(()) => return Redirect::to("/").into_response(),
        Err(OpError::Invalid(reason)) if reason == NAME_MISMATCH || reason == MALFORMED_NAME => {
            (StatusCode::BAD_REQUEST, "Type the repository name exactly to delete it.".to_string())
        }
        Err(OpError::Conflict(reason)) => (StatusCode::CONFLICT, reason),
        Err(error) => return failed(&portal, Some(&session), &BrowseError::from(error)),
    };
    tracing::warn!("delete of {id} refused: {error}");
    settings_page(&portal, &session, &id, Some(error), form.confirm_name, status).await
}

#[cfg(test)]
#[path = "manage_pages_tests.rs"]
mod tests;
