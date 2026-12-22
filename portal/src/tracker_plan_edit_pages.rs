//! The plan edit form (`POST /t/{key}/docs/{slug}/plan`, and `/r/{id}/docs/{slug}/plan` under the project's repository):
//! one signed-in POST per op of the document page's Edit plan panel, sent as `tracker.editPlan` at the version the page
//! showed. A plan that moved on, or one not stored with its structure, comes back as the conflict banner, as the
//! status form's does; the page shows the panel only for a structured plan and a caller who can write.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};
use serde::Deserialize;

use crate::browse_pages::{failed, signed_in};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{DocumentStep, PlanEdit, PlanEditOp};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::session::Session;
use crate::tracker_docs_pages::view::{doc_href, valid_slug};
use crate::tracker_docs_pages::{render_doc, DocsAt, DocsPath, Page};
use crate::tracker_pages::{banner_of, project_not_found, valid_project_key};
use crate::Portal;

/// Signed-in plan edit routes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/t/{key}/docs/{slug}/plan", post(edit_plan))
        .route("/r/{id}/docs/{slug}/plan", post(edit_plan))
}

/// The Edit plan panel's forms, which share one handler: `op` is `section`, `remove_section`, `add_step`, `tags`, `up`,
/// `down` or `remove`, and a form carries only the fields its op reads.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct PlanEditForm {
    pub(crate) csrf: Option<String>,
    pub(crate) expected_version: String,
    pub(crate) op: String,
    /// The title of the section to set or remove.
    pub(crate) section: String,
    /// The id of the step to add.
    pub(crate) id: String,
    /// The id of the step to tag, move or remove.
    pub(crate) step: String,
    pub(crate) after: String,
    pub(crate) title: String,
    pub(crate) body: String,
    /// Comma separated.
    pub(crate) tags: String,
}

/// Why an edit was not made: the form itself, or the tracker.
enum Failure {
    Form(String),
    Tracker(OpError),
}

impl From<OpError> for Failure {
    fn from(error: OpError) -> Self {
        Self::Tracker(error)
    }
}

/// Where `step` lands after one move up or down among the plan's own steps: the step it goes after, none for first.
/// The outer none is a move that changes nothing (down from the last step).
fn move_target(steps: &[DocumentStep], step: &str, up: bool) -> Result<Option<Option<String>>, Failure> {
    let mut live: Vec<&DocumentStep> = steps.iter().filter(|s| s.position.is_some()).collect();
    live.sort_by_key(|s| s.position);
    let Some(at) = live.iter().position(|s| s.id == step) else {
        return Err(Failure::Form(format!(
            "The plan has no step {step:?}. Reload and try again."
        )));
    };
    let after = if up { at.checked_sub(2) } else { Some(at + 1) };
    Ok(match after {
        Some(i) if i >= live.len() => None,
        Some(i) => Some(Some(live[i].id.clone())),
        None => Some(None),
    })
}

async fn apply(tracker: &Tracker<'_>, key: &str, slug: &str, form: &PlanEditForm) -> Result<(), Failure> {
    let Ok(expected_version) = form.expected_version.trim().parse::<i64>() else {
        return Err(Failure::Form(
            "The form did not carry the plan version. Reload and try again.".to_string(),
        ));
    };
    let tags: Vec<String> = form
        .tags
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    let step = form.step.trim();
    let edit = match form.op.trim() {
        "section" => PlanEdit {
            op: PlanEditOp::Section,
            title: Some(form.section.trim()),
            body: Some(&form.body),
            ..PlanEdit::default()
        },
        "remove_section" => PlanEdit {
            op: PlanEditOp::RemoveSection,
            title: Some(form.section.trim()),
            ..PlanEdit::default()
        },
        "add_step" => PlanEdit {
            op: PlanEditOp::AddStep,
            id: Some(form.id.trim()),
            title: Some(form.title.trim()),
            body: Some(&form.body),
            tags: Some(&tags),
            after: Some(form.after.trim()).filter(|a| !a.is_empty()),
        },
        "tags" => PlanEdit {
            op: PlanEditOp::Tags,
            id: Some(step),
            tags: Some(&tags),
            ..PlanEdit::default()
        },
        "remove" => PlanEdit {
            op: PlanEditOp::RemoveStep,
            id: Some(step),
            ..PlanEdit::default()
        },
        direction @ ("up" | "down") => {
            let detail = tracker.get_document(key, slug).await?;
            let Some(after) = move_target(&detail.steps, step, direction == "up")? else {
                return Ok(());
            };
            let edit = PlanEdit {
                op: PlanEditOp::MoveStep,
                id: Some(step),
                after: after.as_deref(),
                ..PlanEdit::default()
            };
            tracker.edit_plan(key, slug, expected_version, &edit).await?;
            return Ok(());
        }
        _ => PlanEdit::default(),
    };
    tracker.edit_plan(key, slug, expected_version, &edit).await?;
    Ok(())
}

async fn edit_plan(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<DocsPath>,
    Form(form): Form<PlanEditForm>,
) -> Response {
    if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("tracker plan edit refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let slug = path.slug.as_str();
    if !valid_slug(slug) || path.key.as_deref().is_some_and(|key| !valid_project_key(key)) {
        return project_not_found(&portal, signed_in(&portal, Some(&session)).await);
    }
    let at = match DocsAt::find(&portal, Some(&session), &path).await {
        Ok(at) => at,
        Err(answer) => return *answer,
    };
    let key = at.key.clone();
    let bearer = token(&session).await;
    let failure = match apply(&portal.gateway.tracker(Some(&bearer)), &key, slug, &form).await {
        Ok(()) => return Redirect::to(&doc_href(&at.docs_base(), slug)).into_response(),
        Err(failure) => failure,
    };
    let (status, banner) = match failure {
        Failure::Form(message) => (StatusCode::BAD_REQUEST, Banner::err(message)),
        Failure::Tracker(error) => {
            let Some(refusal) = banner_of(&error, "Editing the plan is unavailable right now. Try again later.") else {
                return failed(&portal, Some(&session), &BrowseError::from(error)).await;
            };
            if refusal.0 == StatusCode::NOT_FOUND {
                return project_not_found(&portal, signed_in(&portal, Some(&session)).await);
            }
            tracing::warn!("tracker plan edit on {key:?}/{slug:?} refused: {error}");
            refusal
        }
    };
    let kept = Page {
        refusal: Some((status, banner)),
        ..Page::default()
    };
    render_doc(&portal, Some(&session), at, slug, Default::default(), kept).await
}

#[cfg(test)]
#[path = "tracker_plan_edit_pages_tests.rs"]
mod tests;
