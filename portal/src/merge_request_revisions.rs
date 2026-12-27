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

use crate::branch_names::Ends;
use crate::browse_pages::COUNT_BUDGET;
use crate::browse_pages::{now_ms, page, signed_in};
use crate::gateway::review::MergeRequest;
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::history::{Count, History, HistoryQuery, HISTORY_PAGE};
use crate::lore::RepositoryId;
use crate::merge_request_base::{diff_pair, source_head};
use crate::merge_request_files::changed;
use crate::merge_request_pages::{counted, files_label, head, read_merge_request, revisions_text, Head, Read};
use crate::pages::{ago, encode_path};
use crate::pages_history::{first_line, hex};
use crate::read_budget;
use crate::session::Session;
use crate::views::{initials, Accounts, Names, User};
use crate::Portal;

/// `GET /r/{id}/mr/{mr}/revisions`, which a visitor without a session may read.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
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
    /// The tab counts and the head's "18 revisions", each none when it was not counted (the revisions: without a fork
    /// point).
    files_count: Option<String>,
    revisions_count: Option<String>,
    revisions_text: Option<String>,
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

/// Where the list of a merge request's own revisions ends: where its source branch forked from its target branch, of
/// its branches `ends`, also after the target was merged into the source. It is the source's first
/// stack entry when that entry is the target branch; none when it is another branch, there is none or a branch was not
/// read.
pub(crate) fn fork_point(ends: &Ends) -> Option<Bytes> {
    match (&ends.source, &ends.target) {
        (Some(source), Some(target)) => fork_of(source, target),
        _ => None,
    }
}

/// Where `source` forked from `target`: its first stack entry when that entry is `target`.
pub(crate) fn fork_of(source: &Branch, target: &Branch) -> Option<Bytes> {
    source
        .stack
        .first()
        .filter(|fork| fork.branch_id == target.id)
        .map(|fork| fork.revision_signature.clone())
}

/// One page of the first-parent history from `head`: back to `fork` when there is one, else along `source` (when it was
/// read) as far as it reaches.
pub(crate) async fn source_history(
    repo: &Repo<'_>,
    source: Option<&Branch>,
    head: Bytes,
    fork: Option<Bytes>,
) -> Result<History, BrowseError> {
    let query = HistoryQuery {
        branch: if fork.is_some() {
            None
        } else {
            source.map(|branch| branch.id.clone())
        },
        source: Some(head),
        target: fork,
        limit: HISTORY_PAGE,
    };
    repo.history(query).await
}

/// The rows of `history`, each linking its revision under `repo_href` and naming its author by `names`; `now` dates
/// them.
pub(crate) fn rows(history: &History, repo_href: &str, names: &Names, now: u64) -> Vec<Row> {
    history
        .revisions
        .iter()
        .map(|revision| {
            let author = names.of(&revision.created_by);
            Row {
                number: revision.number,
                message: first_line(&revision.commit_message).to_string(),
                href: format!("{repo_href}/rev/{}", hex(&revision.id)),
                initials: initials(&author),
                author,
                when: ago(revision.timestamp, now),
            }
        })
        .collect()
}

/// The names of the authors of `history`'s revisions, read once through `accounts`.
pub(crate) async fn authors(accounts: &Accounts<'_>, history: &History) -> Names {
    accounts
        .names(history.revisions.iter().map(|revision| revision.created_by.as_str()))
        .await
}

/// The source's history from its head back to the fork point of its branches `ends`: one history read.
async fn walk(repo: &Repo<'_>, mr: &MergeRequest, ends: &Ends) -> Result<Walk, BrowseError> {
    let head = source_head(mr)?;
    let fork = fork_point(ends);
    let forked = fork.is_some();
    Ok(Walk {
        history: source_history(repo, ends.source.as_ref(), head, fork).await?,
        forked,
    })
}

/// The history [`walk`] reads and, by [`COUNT_BUDGET`], the Files changed tab's count of the files diff the Files changed
/// page shows (one diff read, no content).
async fn read(
    portal: &Portal,
    session: Option<&Session>,
    repository: RepositoryId,
    mr: &MergeRequest,
    ends: &Ends,
) -> Result<(Walk, Option<String>), BrowseError> {
    let repo = Repo::open(portal, session, repository, Instant::now()).await?;
    let deadline = tokio::time::Instant::now() + COUNT_BUDGET;
    let files = counted(deadline, "files", &mr.id, async {
        match diff_pair(&repo, mr, ends).await? {
            Some(pair) => changed(&repo, pair).await.map(Some),
            None => Ok(None),
        }
    });
    let (walked, files) = tokio::join!(walk(&repo, mr, ends), files);
    Ok((walked?, files.flatten().map(|(count, cut)| files_label(count, cut))))
}

async fn view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, mr)): Path<(String, String)>,
) -> Response {
    let session = session.as_deref();
    let Read {
        repository,
        bearer,
        view,
        repo_name,
        ends,
    } = match read_merge_request(&portal, session, &id, &mr, "").await {
        Ok(read) => read,
        Err(response) => return *response,
    };
    let hex_id = repository.hex();
    let repo_href = format!("/r/{hex_id}");
    let mr = &view.merge_request;
    let now = now_ms();
    let walked = read(&portal, session, repository, mr, &ends).await;
    let (rows, count, fork_unknown, failed, files_count) = match walked {
        Ok((Walk { history, forked }, files_count)) => {
            let accounts = Accounts {
                gateway: &portal.gateway,
                bearer,
                repository,
            };
            let rows = rows(&history, &repo_href, &authors(&accounts, &history).await, now);
            let count = Count {
                revisions: history.revisions.len(),
                more: history.more,
            }
            .label();
            (rows, count, !forked, false, files_count)
        }
        Err(error) => {
            read_budget::failed(&format!("the revisions of merge request {}", mr.id), &error);
            (Vec::new(), String::new(), false, true, None)
        }
    };
    // Counted back to the fork point only, as the Conversation page counts them.
    let revisions_count = (!fork_unknown && !failed).then(|| count.clone());
    let model = RevisionsPage {
        title: format!("Revisions · {}", mr.title),
        user: signed_in(&portal, session).await,
        repo_name,
        href: format!("{repo_href}/mr/{}", encode_path(&mr.id)),
        head: head(mr, &ends, &repo_href, now),
        repo_href,
        tab: "revisions",
        files_count,
        revisions_text: revisions_text(revisions_count.as_deref()),
        revisions_count,
        rows,
        count,
        fork_unknown,
        failed,
    };
    page(&portal, "merge-request-revisions.html", &model)
}
