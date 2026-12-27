//! The forms of a merge request's Conversation page but the review ones ([`crate::merge_request_review`]), and what
//! every form of its pages shares: the CSRF check, the refusal banners and the text a refused form keeps.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};
use serde::Deserialize;

use crate::browse_pages::failed;
use crate::gateway::review::{NewComment, OwnersAsked, SourceBranchDeletion};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_action::Outcome;
use crate::merge_request_drafts::Typed;
use crate::merge_request_pages::{query_value, render, token, Shown};
use crate::pages::encode_path;
use crate::session::Session;
use crate::source_branch;
use crate::Portal;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/mr/{mr}/comment", post(comment))
        .route("/r/{id}/mr/{mr}/resolve", post(resolve))
        .route("/r/{id}/mr/{mr}/close", post(close))
        .route("/r/{id}/mr/{mr}/reopen", post(reopen))
        .route("/r/{id}/mr/{mr}/ready", post(ready))
        .route("/r/{id}/mr/{mr}/reviewers", post(reviewers))
        .route("/r/{id}/mr/{mr}/ask-owners", post(ask_owners))
        .route("/r/{id}/mr/{mr}/edit", post(edit))
        .route("/r/{id}/mr/{mr}/delete-source-branch", post(delete_source))
        .merge(crate::merge_request_merge::routes())
        .merge(crate::merge_request_update::routes())
}

/// `reviewapi`'s Conflict reason for a reopen whose source branch was deleted.
const REOPEN_SOURCE_DELETED: &str = "the source branch was deleted; bring it back before you reopen";

#[derive(Default, Deserialize)]
#[serde(default)]
struct CommentForm {
    csrf: Option<String>,
    cursor: String,
    body: String,
    thread_root: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ResolveForm {
    csrf: Option<String>,
    cursor: String,
    comment_id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct PlainForm {
    csrf: Option<String>,
    cursor: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ReviewersForm {
    csrf: Option<String>,
    cursor: String,
    reviewers: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct EditForm {
    csrf: Option<String>,
    cursor: String,
    title: String,
    description: String,
}

/// What a refused form sent, shown again in its form; `open` names the `<details>` form that stays open.
#[derive(Default)]
pub(crate) struct Kept {
    pub(crate) comment: String,
    pub(crate) reply_root: String,
    pub(crate) reply: String,
    /// What the review popover and the draft forms held.
    pub(crate) typed: Typed,
    pub(crate) reviewers: Option<String>,
    pub(crate) edit: Option<(String, String)>,
    pub(crate) open: &'static str,
    /// Why the source branch was not deleted.
    pub(crate) refused_delete: Option<SourceBranchDeletion>,
    /// The reopen was refused because the source branch is gone.
    pub(crate) source_gone: bool,
    /// What `review.askOwners` answered.
    pub(crate) owners_asked: Option<OwnersAsked>,
    /// What a press of the Merge button came to.
    pub(crate) merge: Option<Outcome>,
    /// What a press of Update branch came to.
    pub(crate) update: Option<crate::update_action::Outcome>,
    /// The revision a press of Update branch answered with, as the address it redirected to names it.
    pub(crate) updated: String,
    /// How often the page has read itself again for it.
    pub(crate) updated_reads: u8,
}

impl Kept {
    /// Whether the page drawn with this holds typed text that only it has.
    pub(crate) fn hands_back(&self) -> bool {
        !self.comment.is_empty()
            || !self.reply.is_empty()
            || self.edit.is_some()
            || self.reviewers.is_some()
            || !self.typed.body.is_empty()
            || !self.typed.edits.is_empty()
            || self.typed.lost.is_some()
    }
}

/// `reason` as a sentence: its first letter upper case, a full stop at its end.
pub(crate) fn sentence(reason: &str) -> String {
    let mut chars = reason.chars();
    let mut text: String = chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    if !text.ends_with('.') {
        text.push('.');
    }
    text
}

/// The banner and status of a refused write (`doing` names it in the retry text); `None` for an error that is a
/// page of its own.
fn refused(error: &OpError, doing: &str) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Invalid(reason) => (StatusCode::BAD_REQUEST, Banner::err(sentence(reason))),
        OpError::Conflict(reason) => (StatusCode::CONFLICT, Banner::err(sentence(reason))),
        OpError::Forbidden(_) => (StatusCode::FORBIDDEN, Banner::err("Only the author may do that.")),
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err(format!("{doing} is unavailable right now. Try again later.")),
        ),
        OpError::Unauthorized | OpError::NotFound | OpError::Failed(_) => return None,
    })
}

/// A write's refusal before any call: a form without the session's CSRF token, or a URL naming no repository.
pub(crate) async fn checked(
    portal: &Portal,
    session: &Session,
    csrf: Option<&str>,
    id: &str,
    what: &str,
) -> Option<Response> {
    if !csrf_ok(session, csrf) {
        tracing::warn!("{what} refused: the form does not carry the session's CSRF token");
        return Some(StatusCode::FORBIDDEN.into_response());
    }
    if RepositoryId::parse(id).is_none() {
        tracing::warn!("the repository id {id:?} in the URL is not a repository id");
        return Some(failed(portal, Some(session), &BrowseError::NotFound).await);
    }
    None
}

/// The answer to a write that answered `sent`: 303 to the page `at` names when the op took it, since review.comment
/// and review.review are not safe to send twice; else the page with the refusal's banner.
async fn answered(
    portal: &Portal,
    session: &Session,
    at: Shown<'_>,
    sent: Result<(), OpError>,
    doing: &str,
    kept: Kept,
) -> Response {
    let error = match sent {
        Ok(()) => {
            let repository = RepositoryId::parse(at.id).map_or_else(|| at.id.to_string(), |id| id.hex());
            let mut href = format!("/r/{repository}/mr/{}", encode_path(at.mr));
            if !at.cursor.is_empty() {
                href = format!("{href}?cursor={}", query_value(at.cursor));
            }
            return Redirect::to(&href).into_response();
        }
        Err(error) => error,
    };
    match refusal(portal, session, error, doing, at.mr).await {
        Ok((status, banner)) => render(portal, Some(session), &at, kept, Some(banner), status).await,
        Err(page) => *page,
    }
}

/// The banner and status of `error`, a write `doing` on merge request `mr` refused; the page of its own an error that
/// is no refusal answers instead.
pub(crate) async fn refusal(
    portal: &Portal,
    session: &Session,
    error: OpError,
    doing: &str,
    mr: &str,
) -> Result<(StatusCode, Banner), Box<Response>> {
    let Some(refusal) = refused(&error, doing) else {
        return Err(Box::new(failed(portal, Some(session), &BrowseError::from(error)).await));
    };
    tracing::warn!("{doing} on merge request {mr} refused: {error}");
    Ok(refusal)
}

async fn comment(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<CommentForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "comment").await {
        return refusal;
    }
    let token = token(&session).await;
    let new = NewComment {
        body: &form.body,
        thread_root: &form.thread_root,
        ..NewComment::default()
    };
    let sent = portal.gateway.review(&token).comment(&mr, &new).await.map(drop);
    let kept = if form.thread_root.is_empty() {
        Kept {
            comment: form.body,
            ..Kept::default()
        }
    } else {
        Kept {
            reply_root: form.thread_root,
            reply: form.body,
            ..Kept::default()
        }
    };
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Commenting",
        kept,
    )
    .await
}

async fn resolve(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<ResolveForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "resolve").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).resolve(&mr, &form.comment_id).await;
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Resolving",
        Kept::default(),
    )
    .await
}

async fn close(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "close").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).close(&mr).await.map(drop);
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Closing",
        Kept::default(),
    )
    .await
}

async fn reopen(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "reopen").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).reopen(&mr).await.map(drop);
    if matches!(&sent, Err(OpError::Conflict(reason)) if reason == REOPEN_SOURCE_DELETED) {
        tracing::warn!("Reopening merge request {mr} refused: its source branch is deleted");
        let kept = Kept {
            source_gone: true,
            ..Kept::default()
        };
        let at = Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        };
        return render(&portal, Some(&session), &at, kept, None, StatusCode::CONFLICT).await;
    }
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Reopening",
        Kept::default(),
    )
    .await
}

/// Asks review to delete the source branch of a merged request, once. 303 to the page when the branch is gone; else the
/// page with why it was not deleted, or that the portal cannot tell when the answer was lost.
async fn delete_source(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "delete source branch").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal
        .gateway
        .review(&token)
        .delete_source_branches(std::slice::from_ref(&mr))
        .await;
    let unanswered = |result: &str| SourceBranchDeletion {
        merge_request_id: mr.clone(),
        result: result.to_string(),
        ..SourceBranchDeletion::default()
    };
    let answer = match sent {
        Ok(answers) => answers
            .into_iter()
            .find(|a| a.merge_request_id.eq_ignore_ascii_case(&mr))
            .unwrap_or_else(|| unanswered("unknown")),
        // The request may have reached review: the branch may be deleted.
        Err(error @ (OpError::Unavailable(_) | OpError::Failed(_))) => {
            tracing::warn!("delete source branch of merge request {mr}: {error}");
            unanswered("unknown")
        }
        Err(error @ OpError::Forbidden(_)) => {
            tracing::warn!("delete source branch of merge request {mr} refused: {error}");
            unanswered("forbidden")
        }
        Err(error) => {
            let at = Shown {
                id: &id,
                mr: &mr,
                cursor: &form.cursor,
            };
            return answered(
                &portal,
                &session,
                at,
                Err(error),
                "Deleting the branch",
                Kept::default(),
            )
            .await;
        }
    };
    let at = Shown {
        id: &id,
        mr: &mr,
        cursor: &form.cursor,
    };
    if source_branch::deleted(&answer.result) {
        return answered(&portal, &session, at, Ok(()), "Deleting the branch", Kept::default()).await;
    }
    tracing::warn!("delete source branch of merge request {mr} refused: {}", answer.result);
    let status = source_branch::refused(&answer, "", "").0;
    let kept = Kept {
        refused_delete: Some(answer),
        ..Kept::default()
    };
    render(&portal, Some(&session), &at, kept, None, status).await
}

async fn ready(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "ready").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).ready(&mr).await.map(drop);
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Marking ready",
        Kept::default(),
    )
    .await
}

/// The entries of a comma-separated list (labels, reviewer handles), each trimmed, empty ones dropped.
pub(crate) fn comma_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(str::to_string)
        .collect()
}

async fn reviewers(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<ReviewersForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "set reviewers").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal
        .gateway
        .review(&token)
        .set_reviewers(&mr, &comma_list(&form.reviewers))
        .await
        .map(drop);
    let kept = Kept {
        reviewers: Some(form.reviewers),
        open: "reviewers",
        ..Kept::default()
    };
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Changing reviewers",
        kept,
    )
    .await
}

/// Asks review to add the owners of the unmet rules, once, and draws the page with who was and was not asked; the
/// answer lives only in this response, so it is not redirected.
async fn ask_owners(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<PlainForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "ask owners").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal.gateway.review(&token).ask_owners(&mr).await;
    let at = Shown {
        id: &id,
        mr: &mr,
        cursor: &form.cursor,
    };
    match sent {
        Ok(answer) => {
            let kept = Kept {
                owners_asked: Some(answer),
                ..Kept::default()
            };
            render(&portal, Some(&session), &at, kept, None, StatusCode::OK).await
        }
        // Review refuses a non-author and an author without write; its reason says which.
        Err(OpError::Forbidden(reason)) => {
            tracing::warn!("asking the owners of merge request {mr} refused: {reason}");
            let banner = Banner::err(sentence(&reason));
            render(
                &portal,
                Some(&session),
                &at,
                Kept::default(),
                Some(banner),
                StatusCode::FORBIDDEN,
            )
            .await
        }
        Err(error) => answered(&portal, &session, at, Err(error), "Asking the owners", Kept::default()).await,
    }
}

async fn edit(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<EditForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "edit").await {
        return refusal;
    }
    let token = token(&session).await;
    let sent = portal
        .gateway
        .review(&token)
        .edit(&mr, &form.title, &form.description)
        .await
        .map(drop);
    let kept = Kept {
        edit: Some((form.title, form.description)),
        open: "edit",
        ..Kept::default()
    };
    answered(
        &portal,
        &session,
        Shown {
            id: &id,
            mr: &mr,
            cursor: &form.cursor,
        },
        sent,
        "Editing",
        kept,
    )
    .await
}
