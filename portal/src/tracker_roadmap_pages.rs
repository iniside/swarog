//! The repository's Roadmap tab (`GET /r/{id}/roadmap`): the project's roadmaps with their counts and the milestones on
//! no roadmap, from one `listRoadmaps` answer (`publicRoadmaps` for a signed-out caller). A roadmap's own page is in
//! `tracker_roadmap_detail.rs`.

#[path = "tracker_roadmap_view.rs"]
pub(crate) mod view;

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::Serialize;

use crate::browse_pages::{failed, now_ms, page, signed_in};
use crate::gateway::tracker_roadmap_types::Roadmaps;
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::merge_request_pages::token;
use crate::pages::Failure;
use crate::pages_history::DAY_MS;
use crate::request_id::{self, RetryForm};
use crate::session::Session;
use crate::tracker_pages::{project_not_found, InRepository, ProjectChrome};
use crate::views::User;
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 2] = [
    ("repo-roadmap.html", include_str!("templates/repo-roadmap.html")),
    (
        "repo-roadmap-macros.html",
        include_str!("templates/repo-roadmap-macros.html"),
    ),
];

/// The Roadmap tab, read by anyone who can read the project: mounted with `optional_session` + `anonymous_limiter`.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/roadmap", get(roadmap))
}

/// What `repo-roadmap.html` draws. `state` is `ok` or `error`.
#[derive(Serialize)]
struct RoadmapPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    state: &'static str,
    /// `New roadmap`, for a caller who writes to the project.
    new_href: Option<String>,
    issues_href: String,
    unassigned_href: String,
    unassigned_filter_href: String,
    /// Open roadmaps by name, then the archived ones.
    open: Vec<view::RoadmapItem>,
    archived: Vec<view::RoadmapItem>,
    /// The milestones on no roadmap.
    no_roadmap: Vec<view::MilestoneView>,
    unassigned_open: i64,
    /// The "Not on a roadmap" panel is drawn: a milestone or an open item is on no roadmap or milestone.
    other: bool,
    failure: Option<Failure>,
    retry: Option<RetryForm>,
}

/// The status, failure and retry form of a failed read, for the error state of a roadmap page.
pub(crate) fn error_parts(error: &OpError) -> (StatusCode, Failure, Option<RetryForm>) {
    let status = if matches!(error, OpError::Unavailable(_)) {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::INTERNAL_SERVER_ERROR
    };
    let request = request_id::current();
    let retry = request
        .as_ref()
        .and_then(|tag| tag.retry.as_deref())
        .map(request_id::retry_form);
    let failure = Failure {
        status: status.as_u16(),
        request_id: request.map(|tag| format!("req:{}", tag.id)),
    };
    (status, failure, retry)
}

async fn roadmap(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
) -> Response {
    let session = session.as_deref();
    let in_repository = match InRepository::open(&portal, session, &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    let InRepository { view: repo, project } = in_repository;
    let bearer = match session {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let (listed, user) = tokio::join!(tracker.list_roadmaps(&project.key), signed_in(&portal, session));
    let chrome = ProjectChrome::in_repository(&project, user.is_some(), repo);
    let can_create = user.is_some() && chrome.can_write;
    let mut model = RoadmapPage {
        title: format!("{} roadmap", chrome.key),
        user,
        nav: "tracker",
        tab: "roadmap",
        state: "ok",
        new_href: can_create.then(|| format!("{}/roadmaps/new", chrome.base)),
        issues_href: chrome.href.clone(),
        unassigned_href: format!("{}?q=no:milestone+state:open", chrome.href),
        unassigned_filter_href: format!("{}?q=no:milestone", chrome.href),
        project: chrome,
        open: Vec::new(),
        archived: Vec::new(),
        no_roadmap: Vec::new(),
        unassigned_open: 0,
        other: false,
        failure: None,
        retry: None,
    };
    let status = match listed {
        Ok(Roadmaps {
            roadmaps,
            no_roadmap,
            unassigned_open,
        }) => {
            let today = i64::try_from(now_ms() / DAY_MS).unwrap_or(0);
            let (archived, open): (Vec<_>, Vec<_>) = roadmaps
                .iter()
                .map(|row| view::roadmap_item(&model.project, row, today))
                .partition(|item| item.archived);
            model.open = open;
            model.archived = archived;
            model.other = !no_roadmap.is_empty() || unassigned_open > 0;
            model.no_roadmap = view::views(&model.project, &no_roadmap, today);
            model.unassigned_open = unassigned_open;
            StatusCode::OK
        }
        Err(OpError::NotFound) => return project_not_found(&portal, model.user),
        Err(error @ (OpError::Unavailable(_) | OpError::Failed(_))) => {
            tracing::warn!("the roadmaps could not be read: {error}");
            let (status, failure, retry) = error_parts(&error);
            model.failure = Some(failure);
            model.retry = retry;
            model.state = "error";
            status
        }
        Err(error) => return failed(&portal, session, &BrowseError::from(error)).await,
    };
    let mut response = page(&portal, "repo-roadmap.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

#[cfg(test)]
#[path = "tracker_roadmap_pages_tests.rs"]
pub(crate) mod tests;
