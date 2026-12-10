//! A merge request's Revisions page, `GET /r/{id}/mr/{mr}/revisions`: one page of the source's first-parent history,
//! newest first, from the merge request's source head back to where the source branch forked from the target branch.
//! A source branch whose first stack entry is not the target branch (or that could not be read) is listed from the
//! source head with "fork point unknown"; a history that could not be read is a notice, never an empty list.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use lore_wire::lore::model::v1::Branch;
use serde::Serialize;
use tonic::codegen::Bytes;

use crate::browse_pages::{now_ms, page, user};
use crate::gateway::review::MergeRequest;
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::history::{Count, History, HistoryQuery, HISTORY_PAGE};
use crate::lore::{BranchQuery, RepositoryId};
use crate::merge_request_pages::{head, read_merge_request, Head, Read};
use crate::pages::{ago, encode_path};
use crate::pages_history::{first_line, hex, unhex};
use crate::session::Session;
use crate::views::{initials, User};
use crate::Portal;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/{mr}/revisions", get(view))
}

/// One revision as `templates/revision-row.html` draws it.
#[derive(Serialize)]
pub(crate) struct Row {
    number: u64,
    message: String,
    href: String,
    author: String,
    initials: String,
    when: String,
}

#[derive(Serialize)]
struct RevisionsPage {
    title: String,
    user: Option<User>,
    repo_name: String,
    repo_href: String,
    href: String,
    head: Head,
    tab: &'static str,
    rows: Vec<Row>,
    /// How many revisions the page lists: "3", or "100+" when the walk had more.
    count: String,
    fork_unknown: bool,
    /// The history could not be read: the page says so in place of the list.
    failed: bool,
}

/// One page of the source's history; `forked` when it ends at the fork point from the target branch.
struct Walk {
    history: History,
    forked: bool,
}

/// The source branch of a merge request, when it was read, and where it forked from the target branch.
pub(crate) struct ForkPoint {
    pub(crate) source: Option<Branch>,
    /// The source's first stack entry when that entry is the target branch; none when it is another branch, there is
    /// none or a branch could not be read.
    pub(crate) fork: Option<Bytes>,
}

/// Where `mr`'s source branch forked from its target branch: one read of each branch.
pub(crate) async fn fork_point(repo: &Repo<'_>, mr: &MergeRequest) -> ForkPoint {
    let (source, target) = tokio::join!(
        repo.branch(BranchQuery::Name(mr.source_branch.clone())),
        repo.branch(BranchQuery::Name(mr.target_branch.clone())),
    );
    let fork = match (&source, &target) {
        (Ok(source), Ok(target)) => fork_of(source, target),
        (source, target) => {
            if let Err(error) = source {
                tracing::warn!("the source branch of merge request {} could not be read: {error}", mr.id);
            }
            if let Err(error) = target {
                tracing::warn!("the target branch of merge request {} could not be read: {error}", mr.id);
            }
            None
        }
    };
    ForkPoint { source: source.ok(), fork }
}

/// Where `source` forked from `target`: its first stack entry when that entry is `target`.
pub(crate) fn fork_of(source: &Branch, target: &Branch) -> Option<Bytes> {
    source.stack.first().filter(|fork| fork.branch_id == target.id).map(|fork| fork.revision_signature.clone())
}

/// One page of the first-parent history from `head`: back to `fork` when there is one, else along `source` (when it was
/// read) as far as it reaches.
pub(crate) async fn source_history(repo: &Repo<'_>, source: Option<&Branch>, head: Bytes, fork: Option<Bytes>) -> Result<History, BrowseError> {
    let query = HistoryQuery {
        branch: if fork.is_some() { None } else { source.map(|branch| branch.id.clone()) },
        source: Some(head),
        target: fork,
        limit: HISTORY_PAGE,
    };
    repo.history(query).await
}

/// The rows of `history`, each linking its revision under `repo_href`; `now` dates them.
pub(crate) fn rows(history: &History, repo_href: &str, now: u64) -> Vec<Row> {
    history
        .revisions
        .iter()
        .map(|revision| Row {
            number: revision.number,
            message: first_line(&revision.commit_message).to_string(),
            href: format!("{repo_href}/rev/{}", hex(&revision.id)),
            author: revision.created_by.clone(),
            initials: initials(&revision.created_by),
            when: ago(revision.timestamp, now),
        })
        .collect()
}

/// The source's history from its head: the fork point, then one history read.
async fn walk(portal: &Portal, session: &Session, repository: RepositoryId, mr: &MergeRequest) -> Result<Walk, BrowseError> {
    let head = unhex(&mr.source_head).ok_or_else(|| not_found(format_args!("source head {:?} is not hex", mr.source_head)))?;
    let repo = Repo::open(portal, Some(session), repository, Instant::now()).await?;
    let ForkPoint { source, fork } = fork_point(&repo, mr).await;
    let forked = fork.is_some();
    Ok(Walk { history: source_history(&repo, source.as_ref(), Bytes::from(head), fork).await?, forked })
}

async fn view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
) -> Response {
    let Read { repository, view, repo_name, .. } = match read_merge_request(&portal, &session, &id, &mr, "").await {
        Ok(read) => read,
        Err(response) => return *response,
    };
    let hex_id = repository.hex();
    let repo_href = format!("/r/{hex_id}");
    let mr = &view.merge_request;
    let now = now_ms();
    let walked = walk(&portal, &session, repository, mr).await;
    let (rows, count, fork_unknown, failed) = match walked {
        Ok(Walk { history, forked }) => {
            let rows = rows(&history, &repo_href, now);
            let count = Count { revisions: history.revisions.len(), more: history.more }.label();
            (rows, count, !forked, false)
        }
        Err(error) => {
            tracing::warn!("the revisions of merge request {} could not be read: {error}", mr.id);
            (Vec::new(), String::new(), false, true)
        }
    };
    let model = RevisionsPage {
        title: format!("Revisions · {}", mr.title),
        user: user(Some(&session)),
        repo_name,
        href: format!("{repo_href}/mr/{}", encode_path(&mr.id)),
        head: head(mr, &repo_href, now),
        repo_href,
        tab: "revisions",
        rows,
        count,
        fork_unknown,
        failed,
    };
    page(&portal, "merge-request-revisions.html", &model)
}
