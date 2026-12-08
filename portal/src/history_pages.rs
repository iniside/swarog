//! The signed-in history routes: a branch's revision list, one revision with its diff and the
//! branch list. Each reads through [`Repo`], builds a model in [`crate::pages_history`] and renders it; a
//! Lore failure becomes the D6 page.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use lore_wire::lore::model::v1::Address;
use serde::Deserialize;
use tonic::codegen::Bytes;

use crate::browse_pages::{failed, now_ms, open, page, user};
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::history::{HistoryQuery, RevisionRef};
use crate::pages_history::{
    self, BranchInput, HistoryInput, Read, RevisionInput, MAX_BRANCH_DETAIL, MAX_DIFFS,
};
use crate::session::Session;
use crate::Portal;

/// Revisions on one history page.
const PAGE: u32 = 30;

/// The routes, merged into the signed-in router.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/history", get(history))
        .route("/r/{id}/rev/{signature}", get(revision))
        .route("/r/{id}/branches", get(branches))
}

#[derive(Deserialize)]
struct HistoryParams {
    /// A file or folder the link came from; the revision list has no path filter.
    path: Option<String>,
    /// The signature (hex) the page continues from.
    older: Option<String>,
}

async fn history(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Query(params): Query<HistoryParams>,
) -> Response {
    let built = async {
        let older = match params.older.as_deref() {
            Some(text) => Some(Bytes::from(pages_history::unhex(text).ok_or(BrowseError::NotFound)?)),
            None => None,
        };
        let opened = open(&portal, &session, &id).await?;
        let first = older.is_none();
        let listed = opened
            .repo
            .history(HistoryQuery {
                branch: Some(opened.default_branch.id.clone()),
                source: older,
                target: None,
                limit: PAGE,
            })
            .await?;
        Ok::<_, BrowseError>(pages_history::history(HistoryInput {
            user: user(&session),
            repo: opened.view(&portal),
            revisions: &listed.revisions,
            more: listed.more,
            first,
            path: params.path.as_deref().filter(|p| !p.is_empty()),
            now_ms: now_ms(),
        }))
    }
    .await;
    match built {
        Ok(model) => page(&portal, "history.html", &model),
        Err(error) => failed(&portal, &session, &error),
    }
}

/// What the repository answers for one side of a changed file; a failed read is logged and shown
/// as unread, never failing the page.
async fn read(repo: &Repo<'_>, address: Option<&Address>) -> Read {
    let Some(address) = address else { return Read::None };
    match repo.content(address.clone()).await {
        Ok(content) => Read::Content(content),
        Err(error) => {
            tracing::warn!("a diff side could not be read: {error}");
            Read::Failed
        }
    }
}

async fn revision(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, signature)): Path<(String, String)>,
) -> Response {
    let built = async {
        let signature = Bytes::from(pages_history::unhex(&signature).ok_or(BrowseError::NotFound)?);
        let opened = open(&portal, &session, &id).await?;
        let revision = opened.repo.revision(RevisionRef::Signature(signature)).await?;
        let diff = match &revision.parent_self {
            Some(parent) => Some(
                opened
                    .repo
                    .diff(
                        RevisionRef::Signature(parent.signature.clone()),
                        RevisionRef::Signature(revision.signature.clone()),
                    )
                    .await?,
            ),
            None => None,
        };
        let mut reads = Vec::new();
        if let Some(diff) = &diff {
            for change in pages_history::file_changes(diff).into_iter().take(MAX_DIFFS) {
                reads.push(tokio::join!(
                    read(&opened.repo, change.content_from.as_ref()),
                    read(&opened.repo, change.content_to.as_ref())
                ));
            }
        }
        Ok::<_, BrowseError>(pages_history::revision(RevisionInput {
            user: user(&session),
            repo: opened.view(&portal),
            revision: &revision,
            diff: diff.as_ref(),
            reads,
            known: &opened.known,
            now_ms: now_ms(),
        }))
    }
    .await;
    match built {
        Ok(model) => page(&portal, "revision.html", &model),
        Err(error) => failed(&portal, &session, &error),
    }
}

async fn branches(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
) -> Response {
    let built = async {
        let opened = open(&portal, &session, &id).await?;
        // The head and the movement of each branch are one call each; a branch whose read fails
        // is shown without them, and only the first MAX_BRANCH_DETAIL branches are read.
        let mut heads = Vec::new();
        let mut divergences = Vec::new();
        for (index, branch) in opened.branches.entries.iter().enumerate() {
            if index >= MAX_BRANCH_DETAIL {
                heads.push(None);
                divergences.push(None);
                continue;
            }
            let query = HistoryQuery { branch: Some(branch.id.clone()), limit: 1, ..Default::default() };
            heads.push(match opened.repo.history(query).await {
                Ok(mut listed) if !listed.revisions.is_empty() => Some(listed.revisions.swap_remove(0)),
                Ok(_) => None,
                Err(error) => {
                    tracing::warn!("a branch head could not be read: {error}");
                    None
                }
            });
            divergences.push(match opened.repo.divergence(branch, &opened.default_branch).await {
                Ok(divergence) => divergence,
                Err(error) => {
                    tracing::warn!("a branch's movement could not be read: {error}");
                    None
                }
            });
        }
        let inputs = opened
            .branches
            .entries
            .iter()
            .zip(&heads)
            .zip(&divergences)
            .map(|((branch, head), divergence)| BranchInput { branch, head: head.as_ref(), divergence: *divergence })
            .collect::<Vec<_>>();
        Ok::<_, BrowseError>(pages_history::branches(
            user(&session),
            opened.view(&portal),
            &opened.default_branch,
            &inputs,
            opened.branches.cut,
            now_ms(),
        ))
    }
    .await;
    match built {
        Ok(model) => page(&portal, "branches.html", &model),
        Err(error) => failed(&portal, &session, &error),
    }
}
