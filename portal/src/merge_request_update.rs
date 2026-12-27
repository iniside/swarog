//! Update branch on a merge request's Conversation page: whether it is offered, and `POST /r/{id}/mr/{mr}/update`,
//! which sends one `review.updateBranch` with the signed-in person's own token of the repository.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::auth::exchange::{repo_token, RepoError};
use crate::branch_names::Ends;
use crate::browse_pages::COUNT_BUDGET;
use crate::change_summary::behind;
use crate::gateway::review::MergeRequestView;
use crate::gateway::OpError;
use crate::lore::browse::Repo;
use crate::lore::history::Count;
use crate::lore::RepositoryId;
use crate::merge_request_base::source_head;
use crate::merge_request_forms::{checked, refusal, Kept};
use crate::merge_request_pages::{query_value, render, token, Shown};
use crate::merge_request_revisions::{fork_of, source_history};
use crate::pages::encode_path;
use crate::pages_history::hex;
use crate::session::Session;
use crate::update_action::Outcome;
use crate::{read_budget, Portal};

/// The dialog that confirms the update, and `?confirm=` naming it.
pub(crate) const UPDATE_DIALOG: &str = "update";

/// `review.updateBranch`, Unavailable: what review's own answers say when they refused before the push.
const NOTHING_CHANGED: &str = "nothing was changed";
/// `review.updateBranch`, Conflict: a merge of the request is under way.
const MERGE_RUNNING: &str = "a merge is running";
/// `review.updateBranch`, Conflict: the request was merged or closed meanwhile, or its source branch deleted.
const GONE: [&str; 2] = [
    "merge request is not open",
    "the source branch was deleted, so it cannot be updated",
];

/// How the source branch of an open request stands to its target.
pub(crate) enum Standing {
    /// The target has something new and the source something of its own.
    Offered(Box<Offer>),
    /// The source at this head holds everything the target has.
    Current(String),
    /// Not asked, or a read failed.
    Unknown,
}

/// The button, its hint and the dialog that confirms it.
#[derive(Serialize)]
pub(crate) struct Offer {
    pub(crate) source: String,
    pub(crate) head: String,
    pub(crate) head_short: String,
    pub(crate) target: String,
    pub(crate) target_short: String,
    pub(crate) hint: String,
}

fn short(head: &str) -> String {
    head.chars().take(7).collect()
}

fn hint(target: &str, count: Option<Count>) -> String {
    match count {
        Some(Count {
            revisions: 1,
            more: false,
        }) => {
            format!("{target} has 1 revision this branch does not have.")
        }
        Some(count) if count.revisions > 0 => {
            format!("{target} has {} revisions this branch does not have.", count.label())
        }
        _ => format!("{target} has new revisions this branch does not have."),
    }
}

/// The [`Standing`] of `view`'s branches `ends` for the signed-in `session`; the page drops it for a user who may not
/// write. Update branch is offered only where the target's head and the source's head are both not their merge base: a
/// source that is its own merge base was merged outside the portal and not yet seen as merged, and an update would keep
/// the request open for good. All the reads share one [`COUNT_BUDGET`], as the page's other reads of the Lore server do.
pub(crate) async fn standing(
    portal: &Portal,
    session: Option<&Session>,
    repository: RepositoryId,
    view: &MergeRequestView,
    ends: &Ends,
) -> Standing {
    let mr = &view.merge_request;
    if session.is_none() || mr.state != "open" || !mr.source_deleted_at.is_empty() || view.running_merge.is_some() {
        return Standing::Unknown;
    }
    let (Some(source), Some(target)) = (&ends.source, &ends.target) else {
        return Standing::Unknown;
    };
    let deadline = tokio::time::Instant::now() + COUNT_BUDGET;
    let what = format!("whether merge request {} may be updated", mr.id);
    let opened = Repo::open(portal, session, repository, Instant::now());
    let Some(repo) = read_budget::by(deadline, &what, opened).await else {
        return Standing::Unknown;
    };
    let base = repo.merge_base(target.latest.clone(), source.latest.clone());
    let Some(Some(base)) = read_budget::by(deadline, &what, base).await else {
        return Standing::Unknown;
    };
    if base == target.latest {
        return Standing::Current(hex(&source.latest));
    }
    // The press sends the head review keeps, which follows the branch a moment after a push.
    let kept = source_head(mr).ok();
    if base == source.latest || kept.as_ref() != Some(&source.latest) {
        return Standing::Unknown;
    }
    let count = match fork_of(source, target) {
        Some(fork) => {
            let what = format!("how far the target of merge request {} moved", mr.id);
            let read = async {
                let own = source_history(&repo, Some(source), source.latest.clone(), Some(fork.clone())).await?;
                behind(&repo, target.latest.clone(), base, fork, &own).await
            };
            read_budget::by(deadline, &what, read).await
        }
        None => None,
    };
    let (source_name, target_name) = (ends.source_name(mr), ends.target_name());
    Standing::Offered(Box::new(Offer {
        hint: hint(&target_name, count),
        source: source_name,
        head: mr.source_head.clone(),
        head_short: short(&mr.source_head),
        target: target_name,
        target_short: short(&hex(&target.latest)),
    }))
}

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/{mr}/update", post(update))
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UpdateForm {
    csrf: Option<String>,
    cursor: String,
    /// The source head the page showed.
    head: String,
}

async fn update(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(form): Form<UpdateForm>,
) -> Response {
    if let Some(refused) = checked(&portal, &session, form.csrf.as_deref(), &id, "update").await {
        return refused;
    }
    let at = Shown {
        id: &id,
        mr: &mr,
        cursor: &form.cursor,
    };
    let repository = RepositoryId::parse(&id).map_or_else(|| id.clone(), |id| id.hex());
    let mut page = format!("/r/{repository}/mr/{}", encode_path(&mr));
    let outcome = match repo_token(&portal, &session, &repository, Instant::now()).await {
        Ok(repository_token) => {
            let login = token(&session).await;
            let sent = portal
                .gateway
                .review(&login)
                .update_branch(&mr, &form.head, &repository_token)
                .await;
            match sent {
                Ok(answer) => match (answer.state.as_str(), answer.refusal) {
                    ("updated", _) => {
                        page = format!("{page}?updated={}", query_value(&answer.head));
                        None
                    }
                    ("nothing_new", _) => Some(Outcome::NothingNew),
                    ("refused", Some(why)) => Some(Outcome::Refused(why)),
                    _ => Some(Outcome::Unanswered),
                },
                // The page reads what became of the request.
                Err(OpError::Conflict(reason)) if GONE.contains(&reason.as_str()) => None,
                Err(OpError::Conflict(reason)) if reason == MERGE_RUNNING => Some(Outcome::MergeRunning),
                Err(OpError::Conflict(reason)) => Some(Outcome::Closed(reason)),
                Err(OpError::Forbidden(reason)) => Some(Outcome::Forbidden(reason)),
                // An older gateway has no such route; a merge request that is gone answers its own page below.
                Err(OpError::NotFound) => Some(Outcome::Unoffered),
                Err(OpError::Unavailable(reason)) if reason.contains(NOTHING_CHANGED) => {
                    tracing::warn!("merge request {mr} was not updated: {reason}");
                    Some(Outcome::NotStarted)
                }
                Err(error @ (OpError::Unavailable(_) | OpError::Failed(_))) => {
                    tracing::warn!("updating merge request {mr} got no answer: {error}");
                    Some(Outcome::Unanswered)
                }
                Err(error) => {
                    return match refusal(&portal, &session, error, "Updating", &mr).await {
                        Ok((status, banner)) => {
                            render(&portal, Some(&session), &at, Kept::default(), Some(banner), status).await
                        }
                        Err(page) => *page,
                    }
                }
            }
        }
        Err(RepoError::NotFound) => Some(Outcome::Forbidden(
            "you may not push to this repository any more; the branch was not updated".to_string(),
        )),
        Err(RepoError::Unavailable(error) | RepoError::Failed(error)) => {
            tracing::warn!("updating merge request {mr}: no repository token: {error}");
            Some(Outcome::NoSignIn)
        }
    };
    let Some(outcome) = outcome else {
        if !form.cursor.is_empty() {
            let join = if page.contains('?') { '&' } else { '?' };
            page = format!("{page}{join}cursor={}", query_value(&form.cursor));
        }
        return Redirect::to(&page).into_response();
    };
    let status = match outcome {
        Outcome::Forbidden(_) => StatusCode::FORBIDDEN,
        Outcome::Unanswered | Outcome::NotStarted | Outcome::NoSignIn | Outcome::Unoffered => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        Outcome::NothingNew => StatusCode::OK,
        _ => StatusCode::CONFLICT,
    };
    let kept = Kept {
        update: Some(outcome),
        ..Kept::default()
    };
    render(&portal, Some(&session), &at, kept, None, status).await
}
