//! A roadmap's page (`GET /r/{id}/roadmaps/{roadmap}`, `?view=timeline`): its milestones as the list or the timeline of
//! `tracker_roadmap_view.rs`, from one `getRoadmap` answer (`publicRoadmap` for a signed-out caller).

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, page, signed_in};
use crate::gateway::tracker_roadmap_types::RoadmapDetail;
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::merge_request_pages::token;
use crate::pages::Failure;
use crate::pages_history::DAY_MS;
use crate::request_id::RetryForm;
use crate::session::Session;
use crate::tracker_docs_pages::view::format_ago;
use crate::tracker_pages::{encode_key, InRepository, ProjectChrome};
use crate::tracker_roadmap_pages::error_parts;
use crate::tracker_roadmap_pages::view::{self, RoadmapItem};
use crate::views::User;
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 1] = [(
    "repo-roadmap-detail.html",
    include_str!("templates/repo-roadmap-detail.html"),
)];

/// A roadmap's page, read by anyone who can read the project: mounted with `optional_session` + `anonymous_limiter`.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/roadmaps/{roadmap}", get(roadmap))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Params {
    view: Option<String>,
}

/// The roadmap itself: the heading and the facts line.
#[derive(Serialize)]
struct Head {
    #[serde(flatten)]
    item: RoadmapItem,
    description_html: String,
    version: i64,
    updated: String,
}

/// What `repo-roadmap-detail.html` draws. `state` is `ok`, `empty`, `error` or `not_found`.
#[derive(Serialize)]
struct DetailPage {
    title: String,
    user: Option<User>,
    nav: &'static str,
    tab: &'static str,
    project: ProjectChrome,
    state: &'static str,
    /// `list` or `timeline`.
    view: &'static str,
    /// The tab, and this page (the view switch posts back to it).
    roadmap_href: String,
    detail_href: String,
    /// The links and posts of the roadmap forms (plan step 8), for a caller who writes to the project.
    writer: bool,
    edit_href: String,
    archive_href: String,
    reopen_href: String,
    new_milestone_href: String,
    head: Option<Head>,
    list: Option<view::Roadmap>,
    failure: Option<Failure>,
    retry: Option<RetryForm>,
}

async fn roadmap(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, roadmap)): Path<(String, String)>,
    params: Result<Query<Params>, QueryRejection>,
) -> Response {
    let session = session.as_deref();
    let in_repository = match InRepository::open(&portal, session, &id).await {
        Ok(opened) => opened,
        Err(answer) => return *answer,
    };
    let InRepository { view: repo, project } = in_repository;
    let params = params.ok().map(|Query(p)| p).unwrap_or_default();
    let timeline = params.view.as_deref() == Some("timeline");
    let bearer = match session {
        Some(s) => Some(token(s).await),
        None => None,
    };
    let tracker = portal.gateway.tracker(bearer.as_deref());
    let (read, user) = tokio::join!(tracker.get_roadmap(&project.key, &roadmap), signed_in(&portal, session));
    let chrome = ProjectChrome::in_repository(&project, user.is_some(), repo);
    let detail_href = format!("{}/roadmaps/{}", chrome.base, encode_key(&roadmap));
    let mut model = DetailPage {
        title: format!("{} roadmap", chrome.key),
        writer: user.is_some() && chrome.can_write,
        user,
        nav: "tracker",
        tab: "roadmap",
        state: "ok",
        view: if timeline { "timeline" } else { "list" },
        roadmap_href: format!("{}/roadmap", chrome.base),
        edit_href: format!("{detail_href}/edit"),
        archive_href: format!("{detail_href}/archive"),
        reopen_href: format!("{detail_href}/reopen"),
        new_milestone_href: format!("{}/roadmap/new?roadmap={}", chrome.base, encode_key(&roadmap)),
        detail_href,
        project: chrome,
        head: None,
        list: None,
        failure: None,
        retry: None,
    };
    let status = match read {
        Ok(RoadmapDetail { row, milestones }) => {
            let now = now_ms();
            let today = i64::try_from(now / DAY_MS).unwrap_or(0);
            model.title = format!("{} - {} roadmap", row.roadmap.name, model.project.key);
            model.head = Some(Head {
                item: view::roadmap_item(&model.project, &row, today),
                description_html: if row.roadmap.description.trim().is_empty() {
                    String::new()
                } else {
                    crate::markdown::render_plain(&row.roadmap.description)
                },
                version: row.roadmap.version,
                updated: format_ago(&row.roadmap.updated_at, now),
            });
            if milestones.is_empty() {
                model.state = "empty";
            }
            model.list = Some(view::roadmap(&model.project, &milestones, today));
            StatusCode::OK
        }
        Err(OpError::NotFound | OpError::Invalid(_)) => {
            model.state = "not_found";
            StatusCode::NOT_FOUND
        }
        Err(error @ (OpError::Unavailable(_) | OpError::Failed(_))) => {
            tracing::warn!("the roadmap could not be read: {error}");
            let (status, failure, retry) = error_parts(&error);
            model.failure = Some(failure);
            model.retry = retry;
            model.state = "error";
            status
        }
        Err(error) => return failed(&portal, session, &BrowseError::from(error)).await,
    };
    let mut response = page(&portal, "repo-roadmap-detail.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

#[cfg(test)]
#[path = "tracker_roadmap_detail_tests.rs"]
mod tests;
