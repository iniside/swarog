//! The signed-in history routes: a branch's revision list, one revision with its diff and the
//! branch list. Each reads through [`Repo`], builds a model in [`crate::pages_history`] and renders it; a
//! Lore failure becomes the D6 page.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use futures::stream::{self, StreamExt as _};
use lore_wire::lore::model::v1::Address;
use serde::Deserialize;
use tonic::codegen::Bytes;

use crate::branch_switch::{open_on, refused, view_at, Opening};
use crate::browse_pages::{failed, now_ms, open, page, signed_in};
use crate::cursor_trail::trail_of;
use crate::gateway::review::ListFilter;
use crate::gateway::REVIEW_PAGE;
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::history::{HistoryQuery, RevisionRef};
use crate::lore::RepositoryId;
use crate::pages;
use crate::pages_history::{
    self, BranchInput, BranchesInput, HistoryInput, Read, RevisionInput, SourceOf, DIFF_TIME, MAX_BRANCH_DETAIL,
    MAX_DIFFS,
};
use crate::session::Session;
use crate::Portal;

/// Revisions on one history page.
const PAGE: u32 = 30;
/// How many diff pairs or branches one page reads at once.
const READS_AT_ONCE: usize = 4;
/// How long one page waits for its diff pairs or branch details together; past it the page shows
/// what was read and says so.
pub(crate) const READS_TIME: Duration = Duration::from_secs(15);
/// How long the branches page waits for its merge requests, a decoration it renders without.
const MERGE_REQUESTS_TIME: Duration = Duration::from_secs(1);

/// The outputs of `reads`, at most [`READS_AT_ONCE`] in flight, in order, until all are done or
/// `deadline` passes; `true` with them when it passed first.
pub(crate) async fn gather<T>(
    reads: Vec<impl Future<Output = T>>,
    deadline: tokio::time::Instant,
) -> (Vec<T>, bool) {
    let mut pending = stream::iter(reads).buffered(READS_AT_ONCE);
    let mut done = Vec::new();
    loop {
        match tokio::time::timeout_at(deadline, pending.next()).await {
            Ok(Some(output)) => done.push(output),
            Ok(None) => return (done, false),
            Err(_) => return (done, true),
        }
    }
}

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
    /// The signatures (hex) the pages before this one continued from ([`crate::cursor_trail`]); read only with `older`.
    trail: Option<String>,
    /// The branch the page lists, the default branch without it.
    branch: Option<String>,
}

async fn history(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
    Query(params): Query<HistoryParams>,
) -> Response {
    let built = async {
        let older = match params.older.as_deref() {
            Some(text) => Some(Bytes::from(
                pages_history::unhex(text).ok_or_else(|| not_found(format_args!("older={text:?} is not hex")))?,
            )),
            None => None,
        };
        // A trail without `older` names no page: the first page continues from nothing.
        let from = older.as_deref().map(pages_history::hex);
        let trail = if from.is_none() { Vec::new() } else { trail_of(params.trail.as_deref().unwrap_or_default()) };
        let trail = trail
            .iter()
            .map(|text| pages_history::unhex(text).map(|bytes| pages_history::hex(&bytes)))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| not_found("the trail holds a signature that is not hex"))?;
        let opened = open_on(&portal, session.as_deref(), &id, params.branch.as_deref(), "/history").await?;
        // A page continues from a revision of the page's branch only: loreserver would walk any
        // other branch's revision under this branch's name, and answer an unknown one with an error.
        if let Some(signature) = &older {
            let at = opened.repo.revision(RevisionRef::Signature(signature.clone())).await?;
            if at.identifier.as_ref().is_none_or(|i| i.branch_id != opened.branch.id) {
                return Err(not_found("the older revision is not on the page's branch").into());
            }
        }
        let listed = opened
            .repo
            .history(HistoryQuery {
                branch: Some(opened.branch.id.clone()),
                source: older,
                target: None,
                limit: PAGE,
            })
            .await?;
        let authors = listed.revisions.iter().map(|r| r.created_by.as_str());
        let names = opened.accounts(&portal, session.as_deref()).await.names(authors).await;
        let path = params.path.as_deref().filter(|p| !p.is_empty());
        let route = path.map_or_else(|| "/history".to_string(), |p| format!("/history?path={}", pages::encode_path(p)));
        Ok::<_, Opening>(pages_history::history(HistoryInput {
            user: signed_in(&portal, session.as_deref()).await,
            repo: view_at(&opened, &portal, &route),
            revisions: &listed.revisions,
            more: listed.more,
            from: from.as_deref(),
            trail: &trail,
            path,
            names: &names,
            now_ms: now_ms(),
        }))
    }
    .await;
    match built {
        Ok(model) => page(&portal, "history.html", &model),
        Err(opening) => refused(&portal, session.as_deref(), opening).await,
    }
}

/// What the repository answers for one side of a changed file; a failed read is logged and shown
/// as unread, never failing the page.
pub(crate) async fn read(repo: &Repo<'_>, address: Option<&Address>) -> Read {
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
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, signature)): Path<(String, String)>,
) -> Response {
    let deadline = tokio::time::Instant::now() + READS_TIME;
    let built = async {
        let signature = Bytes::from(
            pages_history::unhex(&signature).ok_or_else(|| not_found(format_args!("revision {signature:?} is not hex")))?,
        );
        let opened = open(&portal, session.as_deref(), &id).await?;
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
        let changes = diff.as_ref().map(pages_history::file_changes).unwrap_or_default();
        // Collected first: a lazy iterator held across the awaits would make the handler not Send.
        let pairs: Vec<_> = changes
            .into_iter()
            .take(MAX_DIFFS)
            .map(|change| async {
                tokio::join!(
                    read(&opened.repo, change.content_from.as_ref()),
                    read(&opened.repo, change.content_to.as_ref())
                )
            })
            .collect();
        let accounts = opened.accounts(&portal, session.as_deref()).await;
        let ((reads, late), names) = tokio::join!(gather(pairs, deadline), accounts.names([revision.created_by.as_str()]));
        let (user, repo, known) = (signed_in(&portal, session.as_deref()).await, opened.view(&portal), opened.known.clone());
        // The line diffs are CPU work bounded by DIFF_TIME: off the runtime's worker threads.
        let page = tokio::task::spawn_blocking(move || {
            pages_history::revision(RevisionInput {
                user,
                repo,
                revision: &revision,
                diff: diff.as_ref(),
                reads,
                late,
                deadline: std::time::Instant::now() + DIFF_TIME,
                known: &known,
                names: &names,
                now_ms: now_ms(),
            })
        });
        page.await.map_err(|error| BrowseError::Failed(format!("the revision page was not built: {error}")))
    }
    .await;
    match built {
        Ok(model) => page(&portal, "revision.html", &model),
        Err(error) => failed(&portal, session.as_deref(), &error).await,
    }
}

/// The open merge request of each source branch of repository `hex`, by branch id hex, the newest when several: one
/// `review.list` page of the open ones and one of the drafts. Empty for a visitor not signed in and when a read fails
/// or outlasts [`MERGE_REQUESTS_TIME`].
async fn merge_requests(portal: &Portal, session: Option<&Session>, hex: &str) -> HashMap<String, SourceOf> {
    let Some(session) = session else { return HashMap::new() };
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let open = ListFilter { repository: hex, state: "open", ..ListFilter::default() };
    let draft = ListFilter { repository: hex, state: "draft", ..ListFilter::default() };
    let both = async { tokio::try_join!(review.list(&open, "", REVIEW_PAGE), review.list(&draft, "", REVIEW_PAGE)) };
    let (open, draft) = match tokio::time::timeout(MERGE_REQUESTS_TIME, both).await {
        Ok(Ok(pages)) => pages,
        Ok(Err(error)) => {
            tracing::warn!("the open merge requests of the branches could not be read: {error}");
            return HashMap::new();
        }
        Err(_) => {
            tracing::warn!("the open merge requests of the branches were not read within {MERGE_REQUESTS_TIME:?}");
            return HashMap::new();
        }
    };
    let mut newest: HashMap<String, (String, SourceOf)> = HashMap::new();
    for mr in open.items.into_iter().chain(draft.items) {
        if newest.get(&mr.source_branch).is_none_or(|(at, _)| *at < mr.created_at) {
            newest.insert(mr.source_branch.clone(), (mr.created_at, SourceOf { id: mr.id, draft: mr.draft }));
        }
    }
    newest.into_iter().map(|(branch, (_, source))| (branch, source)).collect()
}

async fn branches(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
) -> Response {
    let built = async {
        let opened = open(&portal, session.as_deref(), &id).await?;
        // The head and the movement of each branch are three calls; a branch whose read fails is
        // shown without them, and only the first MAX_BRANCH_DETAIL branches are read.
        let details = opened.branches.entries.iter().take(MAX_BRANCH_DETAIL).map(|branch| async {
            // A branch's head is the revision its `latest` names: a fresh branch has no revision of
            // its own, so a walk of its history finds none. A branch nothing was pushed to names none.
            let head = async {
                if crate::lore::unpushed(&branch.latest) {
                    return None;
                }
                match opened.repo.revision(RevisionRef::Signature(branch.latest.clone())).await {
                    Ok(revision) => Some(revision),
                    Err(error) => {
                        tracing::warn!("a branch head could not be read: {error}");
                        None
                    }
                }
            };
            let divergence = async {
                match opened.repo.divergence(branch, &opened.default_branch).await {
                    Ok(divergence) => divergence,
                    Err(error) => {
                        tracing::warn!("a branch's movement could not be read: {error}");
                        None
                    }
                }
            };
            tokio::join!(head, divergence)
        });
        let details: Vec<_> = details.collect();
        let repository = RepositoryId::parse(&id).map(|id| id.hex()).unwrap_or_default();
        let ((mut details, late), merge_requests) = tokio::join!(
            gather(details, tokio::time::Instant::now() + READS_TIME),
            merge_requests(&portal, session.as_deref(), &repository),
        );
        details.resize_with(opened.branches.entries.len(), || (None, None));
        let inputs = opened
            .branches
            .entries
            .iter()
            .zip(&details)
            .map(|(branch, (head, divergence))| BranchInput { branch, head: head.as_ref(), divergence: *divergence })
            .collect::<Vec<_>>();
        let authors = details.iter().filter_map(|(head, _)| head.as_ref()).map(|r| r.created_by.as_str());
        let names = opened.accounts(&portal, session.as_deref()).await.names(authors).await;
        Ok::<_, BrowseError>(pages_history::branches(BranchesInput {
            user: signed_in(&portal, session.as_deref()).await,
            repo: opened.view(&portal),
            default: &opened.default_branch,
            inputs: &inputs,
            cut: opened.branches.cut,
            late,
            names: &names,
            merge_requests: &merge_requests,
            now_ms: now_ms(),
        }))
    }
    .await;
    match built {
        Ok(model) => page(&portal, "branches.html", &model),
        Err(error) => failed(&portal, session.as_deref(), &error).await,
    }
}

#[cfg(test)]
#[path = "history_pages_tests.rs"]
mod tests;
