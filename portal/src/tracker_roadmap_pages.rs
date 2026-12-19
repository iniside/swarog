//! The repository's Roadmap tab (`GET /r/{id}/roadmap`, `?view=timeline`): the project's milestones as a list or a
//! timeline over one `listMilestones` answer (`publicMilestones` for a signed-out caller).

#[path = "tracker_roadmap_view.rs"]
pub(crate) mod view;

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, page, signed_in};
use crate::gateway::tracker_types::Milestones;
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

pub(crate) const TEMPLATES: [(&str, &str); 1] = [("repo-roadmap.html", include_str!("templates/repo-roadmap.html"))];

/// The Roadmap tab, read by anyone who can read the project: mounted with `optional_session` + `anonymous_limiter`.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/roadmap", get(roadmap))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Params {
    view: Option<String>,
}

/// What `repo-roadmap.html` draws. `state` is `ok`, `empty` or `error`.
#[derive(Serialize)]
struct RoadmapPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    state: &'static str,
    /// `list` or `timeline`.
    view: &'static str,
    roadmap_href: String,
    /// `New milestone`, for a caller who writes to the project.
    new_href: Option<String>,
    issues_href: String,
    unassigned_href: String,
    unassigned_filter_href: String,
    roadmap: Option<view::Roadmap>,
    failure: Option<Failure>,
    retry: Option<RetryForm>,
}

async fn roadmap(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
    params: Result<Query<Params>, QueryRejection>,
) -> Response {
    let session = session.as_deref();
    let in_repository = match InRepository::open(&portal, session, &id).await {
        Ok(opened) => opened,
        Err(answer) => return answer,
    };
    let InRepository { view: repo, project } = in_repository;
    let params = params.ok().map(|Query(p)| p).unwrap_or_default();
    let timeline = params.view.as_deref() == Some("timeline");
    let bearer = match session {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let (listed, user) = tokio::join!(tracker.list_milestones(&project.key), signed_in(&portal, session));
    let chrome = ProjectChrome::in_repository(&project, user.is_some(), repo);
    let base = chrome.base.clone();
    let can_create = user.is_some() && chrome.can_write;
    let mut model = RoadmapPage {
        title: format!("{} roadmap", chrome.key),
        user,
        nav: "tracker",
        tab: "roadmap",
        state: "ok",
        view: if timeline { "timeline" } else { "list" },
        roadmap_href: format!("{base}/roadmap"),
        new_href: can_create.then(|| format!("{base}/roadmap/new")),
        issues_href: chrome.href.clone(),
        unassigned_href: format!("{}?q=no:milestone+state:open", chrome.href),
        unassigned_filter_href: format!("{}?q=no:milestone", chrome.href),
        project: chrome,
        roadmap: None,
        failure: None,
        retry: None,
    };
    let status = match listed {
        Ok(Milestones { milestones, .. }) if milestones.is_empty() => {
            model.state = "empty";
            StatusCode::OK
        }
        Ok(listed) => {
            let today = i64::try_from(now_ms() / DAY_MS).unwrap_or(0);
            model.roadmap = Some(view::roadmap(&model.project, &listed, today));
            StatusCode::OK
        }
        Err(OpError::NotFound) => return project_not_found(&portal, model.user),
        Err(error @ (OpError::Unavailable(_) | OpError::Failed(_))) => {
            tracing::warn!("the roadmap's milestones could not be read: {error}");
            let status = if matches!(error, OpError::Unavailable(_)) {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            let request = request_id::current();
            model.retry = request
                .as_ref()
                .and_then(|tag| tag.retry.as_deref())
                .map(request_id::retry_form);
            model.failure = Some(Failure {
                status: status.as_u16(),
                request_id: request.map(|tag| format!("req:{}", tag.id)),
            });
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
mod tests;
