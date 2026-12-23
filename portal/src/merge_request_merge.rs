//! The Merge button of a merge request's Conversation page, `POST /r/{id}/mr/{mr}/merge`: the press is sent once
//! with the signed-in person's own token of the repository, and a lost answer is never read as "nothing was merged".

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};
use serde::Deserialize;

use crate::auth::exchange::{repo_token, RepoError};
use crate::gateway::OpError;
use crate::merge_action::Outcome;
use crate::merge_request_forms::{checked, refusal, Kept};
use crate::merge_request_pages::{query_value, render, token, Shown};
use crate::pages::encode_path;
use crate::reasons::{MERGE_HEAD_MOVED, MERGE_NOT_OPEN, MERGE_RUNNING};
use crate::session::Session;
use crate::Portal;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/{mr}/merge", post(merge))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct MergeForm {
    csrf: Option<String>,
    cursor: String,
    /// The source head the page showed.
    head: String,
}

async fn merge(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<MergeForm>,
) -> Response {
    if let Some(refused) = checked(&portal, &session, form.csrf.as_deref(), &id, "merge").await {
        return refused;
    }
    let at = Shown {
        id: &id,
        mr: &mr,
        cursor: &form.cursor,
    };
    let repository = crate::lore::RepositoryId::parse(&id).map_or_else(|| id.clone(), |id| id.hex());
    let outcome = match repo_token(&portal, &session, &repository, Instant::now()).await {
        Ok(repository_token) => {
            let login = token(&session).await;
            let sent = portal
                .gateway
                .review(&login)
                .merge_now(&mr, &form.head, &repository_token)
                .await;
            match sent {
                Ok(answer) => match (answer.state.as_str(), answer.refusal) {
                    ("refused", Some(why)) => Some(Outcome::Refused(why)),
                    // Merged or running: the page reads which.
                    ("merged" | "running", _) => None,
                    _ => Some(Outcome::Unanswered),
                },
                Err(OpError::Conflict(reason)) if reason == MERGE_RUNNING || reason == MERGE_NOT_OPEN => None,
                Err(OpError::Conflict(reason)) if reason == MERGE_HEAD_MOVED => Some(Outcome::SourceMoved),
                Err(OpError::Conflict(reason)) => Some(Outcome::Closed(reason)),
                Err(OpError::Forbidden(reason)) => Some(Outcome::Forbidden(reason)),
                // An older gateway has no such route; a merge request that is gone answers its own page below.
                Err(OpError::NotFound) => Some(Outcome::Unoffered),
                Err(error @ (OpError::Unavailable(_) | OpError::Failed(_))) => {
                    tracing::warn!("merging merge request {mr} got no answer: {error}");
                    Some(Outcome::Unanswered)
                }
                Err(error) => {
                    return match refusal(&portal, &session, error, "Merging", &mr).await {
                        Ok((status, banner)) => {
                            render(&portal, Some(&session), &at, Kept::default(), Some(banner), status).await
                        }
                        Err(page) => *page,
                    }
                }
            }
        }
        Err(RepoError::NotFound) => Some(Outcome::Forbidden(
            "you may not push to this repository any more; nothing was merged".to_string(),
        )),
        Err(RepoError::Unavailable(error) | RepoError::Failed(error)) => {
            tracing::warn!("merging merge request {mr}: no repository token: {error}");
            Some(Outcome::NoSignIn)
        }
    };
    let Some(outcome) = outcome else {
        let mut href = format!("/r/{repository}/mr/{}", encode_path(&mr));
        if !form.cursor.is_empty() {
            href = format!("{href}?cursor={}", query_value(&form.cursor));
        }
        return Redirect::to(&href).into_response();
    };
    let status = match outcome {
        Outcome::Forbidden(_) => StatusCode::FORBIDDEN,
        Outcome::Unanswered | Outcome::NoSignIn | Outcome::Unoffered => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::CONFLICT,
    };
    let kept = Kept {
        merge: Some(outcome),
        ..Kept::default()
    };
    render(&portal, Some(&session), &at, kept, None, status).await
}
