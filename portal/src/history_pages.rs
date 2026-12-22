//! The history routes: a branch's revision list, one revision with its diff and the
//! branch list. Each reads through [`Repo`], builds a model in [`crate::pages_history`] and renders it; a
//! Lore failure becomes the D6 page.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use futures::stream::{self, StreamExt as _};
use lore_wire::lore::model::v1::{Address, Branch};
use lore_wire::lore::thin_client::v1::Revision;
use lore_wire::urc::model::Revision as ListedRevision;
use serde::Deserialize;
use tonic::codegen::Bytes;

use crate::branch_names;
use crate::branch_switch::{open_on, refused, view_at, Opening};
use crate::browse_pages::{failed, now_ms, open, page, signed_in, COUNT_BUDGET};
use crate::checks;
use crate::cursor_trail::trail_of;
use crate::diff_images::{self, Files};
use crate::gateway::review::{
    ListFilter, MergeRevisionRef, MergedSource, RevisionStatus, SourceBranchDeletion, MAX_BRANCH_DELETIONS,
    MAX_MERGE_REVISIONS,
};
use crate::gateway::{OpError, REVIEW_PAGE};
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::history::{Divergence, HistoryQuery, RevisionRef};
use crate::lore::RepositoryId;
use crate::manage_pages::Banner;
use crate::merge_request_pages::{checked, sentence};
use crate::pages;
use crate::pages_diff::{self, Read, DIFF_TIME, MAX_DIFFS};
use crate::pages_history::{
    self, BranchCounts, BranchInput, BranchesInput, HistoryInput, MergedRequest, OpenSources, ResultPanel, ResultRow,
    RevisionInput, SourceOf, BRANCH_PAGE, DELETE_MERGED_DIALOG,
};
use crate::read_budget;
use crate::revision_comments::{self, Kept, RevisionParams, Target};
use crate::session::Session;
use crate::source_branch::{self, Notice, UNCONFIRMED};
use crate::Portal;

/// Revisions on one history page.
pub(crate) const PAGE: u32 = 30;
/// How many diff pairs or branches one page reads at once.
pub(crate) const READS_AT_ONCE: usize = 4;
/// How long one page waits for its diff pairs or branch details together; past it the page shows
/// what was read and says so.
pub(crate) const READS_TIME: Duration = Duration::from_secs(15);
/// The most branches, after the filter, whose heads the branches page reads to sort them by age: each is one
/// `RevisionInfo` call, so a longer list offers no Active and Stale segments and reads only its rows' heads.
const HEAD_SCAN_CAP: usize = 200;

/// The outputs of `reads`, at most [`READS_AT_ONCE`] in flight, in order, until all are done or
/// `deadline` passes; `true` with them when it passed first.
pub(crate) async fn gather<T>(reads: Vec<impl Future<Output = T>>, deadline: tokio::time::Instant) -> (Vec<T>, bool) {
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

/// The pages, mounted with the browse routes, so a visitor may read them when an anonymous client is configured.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/history", get(history))
        .route("/r/{id}/rev/{signature}", get(revision))
        .route("/r/{id}/branches", get(branches))
}

/// The writes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/branches/delete-merged", post(delete_merged))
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
        let trail = if from.is_none() {
            Vec::new()
        } else {
            trail_of(params.trail.as_deref().unwrap_or_default())
        };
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
        let accounts = opened.accounts(&portal, session.as_deref()).await;
        let repository = RepositoryId::parse(&id).map(|id| id.hex()).unwrap_or_default();
        let (names, merges) = tokio::join!(
            accounts.names(authors),
            merge_revisions(&portal, session.as_deref(), &repository, &listed.revisions),
        );
        let path = params.path.as_deref().filter(|p| !p.is_empty());
        let route = path.map_or_else(
            || "/history".to_string(),
            |p| format!("/history?path={}", pages::encode_path(p)),
        );
        Ok::<_, Opening>(pages_history::history(HistoryInput {
            user: signed_in(&portal, session.as_deref()).await,
            repo: view_at(&opened, &portal, &route),
            revisions: &listed.revisions,
            more: listed.more,
            from: from.as_deref(),
            trail: &trail,
            path,
            names: &names,
            merges: &merges,
            now_ms: now_ms(),
        }))
    }
    .await;
    match built {
        Ok(model) => page(&portal, "history.html", &model),
        Err(opening) => refused(&portal, session.as_deref(), opening).await,
    }
}

/// What the repository answers for one side of a changed file; a failed read is shown as unread and marks the page
/// partial ([`read_budget::failed`]), never failing the page.
pub(crate) async fn read(repo: &Repo<'_>, address: Option<&Address>) -> Read {
    let Some(address) = address else { return Read::None };
    match repo.content(address.clone()).await {
        Ok(content) => Read::Content(content),
        Err(error) => {
            read_budget::failed("a diff side", &error);
            Read::Failed
        }
    }
}

async fn revision(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, signature)): Path<(String, String)>,
    params: Result<Query<RevisionParams>, QueryRejection>,
) -> Response {
    let kept = if session.is_some() {
        params
            .ok()
            .and_then(|Query(params)| {
                let line = params.line.parse().ok()?;
                Some(Kept::Placed(Target {
                    file: params.file,
                    line,
                    side: params.side,
                    body: String::new(),
                }))
            })
            .unwrap_or(Kept::None)
    } else {
        Kept::None
    };
    render_revision(&portal, session.as_deref(), &id, &signature, kept, None, StatusCode::OK).await
}

pub(crate) async fn render_revision(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    signature: &str,
    kept: Kept,
    banner: Option<Banner>,
    status: StatusCode,
) -> Response {
    let deadline = tokio::time::Instant::now() + READS_TIME;
    let built = async {
        let signature = Bytes::from(
            pages_history::unhex(signature)
                .ok_or_else(|| not_found(format_args!("revision {signature:?} is not hex")))?,
        );
        let opened = open(portal, session, id).await?;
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
        let changes = diff.as_ref().map(pages_diff::file_changes).unwrap_or_default();
        let paths: Vec<(String, String)> = changes
            .iter()
            .take(MAX_DIFFS)
            .map(|c| (c.path.clone(), c.path_from.clone()))
            .collect();
        let from = revision.parent_self.as_ref().map(|parent| parent.signature.clone());
        let from = from.unwrap_or_default();
        let accounts = opened.accounts(portal, session).await;
        let repository = RepositoryId::parse(id).map(|id| id.hex()).unwrap_or_default();
        let sig_hex = pages_history::hex(&revision.signature);
        // Read with the same token the page reads the repository with: publicly, the public op.
        let public = opened.repo.opened_publicly();
        let public_read = public || session.is_none();
        let (files, names, merge_request, read_comments, statuses) = tokio::join!(
            diff_images::read_files(
                &opened.repo,
                (&from, &revision.signature),
                &changes,
                usize::MAX,
                deadline
            ),
            accounts.names([revision.created_by.as_str()]),
            merge_revision_of(portal, session, &opened, &repository, &revision, deadline),
            revision_comments::read(portal, session, &repository, &sig_hex, deadline),
            revision_statuses(portal, session.filter(|_| !public), &repository, &sig_hex, deadline),
        );
        let Files { reads, late, linked } = files;
        if late {
            read_budget::late("the diffs of the revision's files", READS_TIME);
        }
        let (user, repo, known) = (
            signed_in(portal, session).await,
            opened.view(portal),
            opened.known.clone(),
        );
        let signed = user.is_some();
        let now = now_ms();
        // A not-found status read means a gateway without the op only while review still answers for the repository:
        // signed in, the comments read shows that.
        let gateway_without_checks = public_read || read_comments.is_some();
        let (comments, more_comments) = read_comments.unwrap_or_default();
        let checks = match statuses {
            Statuses::Read(statuses) => Some(checks::Panel::of("revision", &statuses, &[], public_read, now)),
            Statuses::NotFound if gateway_without_checks => None,
            Statuses::NotFound | Statuses::Failed => Some(checks::Panel::unavailable("revision")),
        };
        // The line diffs are CPU work bounded by DIFF_TIME: off the runtime's worker threads.
        let page = tokio::task::spawn_blocking(move || {
            let mut model = pages_history::revision(RevisionInput {
                user,
                repo,
                revision: &revision,
                diff: diff.as_ref(),
                reads,
                late,
                deadline: std::time::Instant::now() + DIFF_TIME,
                known: &known,
                names: &names,
                merge_request,
                now_ms: now,
            });
            revision_comments::apply(&mut model, &paths, &comments, more_comments, kept, banner, signed, now);
            model.checks = checks;
            model.linked = linked;
            model
        });
        page.await
            .map_err(|error| BrowseError::Failed(format!("the revision page was not built: {error}")))
    }
    .await;
    match built {
        Ok(model) => {
            let mut response = page(portal, "revision.html", &model);
            if response.status() == StatusCode::OK {
                *response.status_mut() = status;
            }
            response
        }
        Err(error) => failed(portal, session, &error).await,
    }
}

async fn merge_revisions(
    portal: &Portal,
    session: Option<&Session>,
    hex: &str,
    revisions: &[ListedRevision],
) -> HashMap<String, MergeRevisionRef> {
    let Some(session) = session else {
        return HashMap::new();
    };
    let signatures: Vec<String> = revisions
        .iter()
        .filter(|r| r.parent_other.is_some())
        .map(|r| pages_history::hex(&r.id))
        .filter(|s| s.len() == 64)
        .take(MAX_MERGE_REVISIONS)
        .collect();
    if signatures.is_empty() {
        return HashMap::new();
    }
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let found = read_budget::within(
        READS_TIME,
        "the merge requests of the history",
        review.by_merge_revisions(hex, &signatures),
    )
    .await;
    found
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.revision.to_ascii_lowercase(), r))
        .collect()
}

/// What reading a revision's statuses gave.
enum Statuses {
    Read(Vec<RevisionStatus>),
    /// The read failed: the page says so, and shows none.
    Failed,
    /// Review answered not found: a gateway without the op, or a repository the caller no longer reads there.
    NotFound,
}

/// The statuses of revision `revision` by `deadline`, as `session`, or publicly without one.
async fn revision_statuses(
    portal: &Portal,
    session: Option<&Session>,
    repository: &str,
    revision: &str,
    deadline: tokio::time::Instant,
) -> Statuses {
    let read = async {
        let token = match session {
            Some(session) => Some(session.login.lock().await.access_token.clone()),
            None => None,
        };
        match portal
            .gateway
            .review_as(token.as_deref())
            .revision_statuses(repository, revision)
            .await
        {
            Ok(statuses) => Ok(Statuses::Read(statuses)),
            Err(OpError::NotFound) => {
                tracing::warn!("review answers not found for the checks of revision {revision} of {repository}");
                Ok(Statuses::NotFound)
            }
            Err(error) => Err(error),
        }
    };
    read_budget::by(deadline, "the checks of the revision", read)
        .await
        .unwrap_or(Statuses::Failed)
}

async fn merge_revision_of(
    portal: &Portal,
    session: Option<&Session>,
    opened: &crate::browse_pages::Opened<'_>,
    repo_hex: &str,
    revision: &Revision,
    deadline: tokio::time::Instant,
) -> Option<MergedRequest> {
    let session = session.filter(|_| revision.parent_other.is_some())?;
    let sig = pages_history::hex(&revision.signature);
    if sig.len() != 64 {
        return None;
    }
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let found = read_budget::by(
        deadline,
        "the merge request of this revision",
        review.by_merge_revisions(repo_hex, std::slice::from_ref(&sig)),
    )
    .await?;
    let matched = found.into_iter().find(|r| r.revision.eq_ignore_ascii_case(&sig))?;
    let mut names = branch_names::names(&opened.branches.entries);
    if !names.contains_key(&matched.target_branch) && opened.branches.cut {
        branch_names::name_past_the_cut(&opened.repo, &mut names, [matched.target_branch.as_str()]).await;
    }
    let target = branch_names::name_in(Some(&names), &matched.target_branch);
    Some(MergedRequest {
        id: matched.merge_request_id,
        number: matched.number,
        target,
    })
}

/// The open merge requests of repository `hex` by source branch ([`OpenSources`]): one `review.list` page of the open
/// ones and one of the drafts, within [`COUNT_BUDGET`]. None for a visitor not signed in and when a read fails or runs
/// late, so the page leaves its Merge request column out and is marked partial.
async fn merge_requests(portal: &Portal, session: Option<&Session>, hex: &str) -> Option<OpenSources> {
    let session = session?;
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let open = ListFilter {
        repository: hex,
        state: "open",
        ..ListFilter::default()
    };
    let draft = ListFilter {
        repository: hex,
        state: "draft",
        ..ListFilter::default()
    };
    let both = async {
        tokio::try_join!(
            review.list(&open, "", REVIEW_PAGE),
            review.list(&draft, "", REVIEW_PAGE)
        )
    };
    let (open, draft) = read_budget::within(COUNT_BUDGET, "the open merge requests of the branches", both).await?;
    let complete = open.next_cursor.is_empty() && draft.next_cursor.is_empty();
    let mut newest: HashMap<String, (String, SourceOf)> = HashMap::new();
    for mr in open.items.into_iter().chain(draft.items) {
        if newest.get(&mr.source_branch).is_none_or(|(at, _)| *at < mr.created_at) {
            let source = SourceOf {
                id: mr.id,
                number: mr.number,
                draft: mr.draft,
            };
            newest.insert(mr.source_branch.clone(), (mr.created_at, source));
        }
    }
    Some(OpenSources {
        by_branch: newest
            .into_iter()
            .map(|(branch, (_, source))| (branch, source))
            .collect(),
        complete,
    })
}

/// What the head read of one branch found: its head revision, none for a branch nothing was pushed to (it names no
/// revision), an error when the read failed or was not made in time.
type HeadRead = Result<Option<Revision>, ()>;

/// The head of `branch`: the revision its `latest` names. A fresh branch has no revision of its own, so a walk of its
/// history finds none; a branch nothing was pushed to names none.
async fn head_of(repo: &Repo<'_>, branch: &Branch) -> HeadRead {
    if crate::lore::unpushed(&branch.latest) {
        return Ok(None);
    }
    repo.revision(RevisionRef::Signature(branch.latest.clone()))
        .await
        .map(Some)
        .map_err(|error| {
            read_budget::failed(&format!("the head of {:?}", branch.name), &error);
        })
}

/// How far `branch` moved from `default` since it forked; none when it did not fork from it (an answer), or when the
/// read failed, which marks the page partial.
async fn divergence_of(repo: &Repo<'_>, branch: &Branch, default: &Branch) -> Option<Divergence> {
    repo.divergence(branch, default).await.unwrap_or_else(|error| {
        read_budget::failed(&format!("the movement of {:?}", branch.name), &error);
        None
    })
}

/// `reads` gathered by `deadline`, one per branch in order, a read not made in time an error.
async fn heads_by(reads: Vec<impl Future<Output = HeadRead>>, deadline: tokio::time::Instant) -> (Vec<HeadRead>, bool) {
    let wanted = reads.len();
    let (mut heads, late) = gather(reads, deadline).await;
    heads.resize_with(wanted, || Err(()));
    (heads, late)
}

/// The Active and Stale counts of the branches whose heads are `heads` at `now_ms`; none when a head was not read.
fn activity(heads: &[HeadRead], now_ms: u64) -> Option<(usize, usize)> {
    let (mut active, mut stale) = (0, 0);
    for head in heads {
        match head {
            Ok(Some(revision)) if pages_history::stale(revision, now_ms) => stale += 1,
            Ok(Some(_)) => active += 1,
            Ok(None) => {}
            Err(()) => return None,
        }
    }
    Some((active, stale))
}

#[derive(Default, Deserialize)]
struct BranchesParams {
    /// The toolbar's filter on the branch name.
    q: Option<String>,
    /// The segment: `mine`, `active` or `stale`; every branch without it.
    show: Option<String>,
    /// The place of the page's first branch among those the filter and the segment keep.
    from: Option<usize>,
    /// The dialog to render open.
    confirm: Option<String>,
}

/// What a bulk delete leaves on the page it is shown over.
#[derive(Default)]
struct Deleted {
    result: Option<ResultPanel>,
    notice: Option<Notice>,
}

async fn branches(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
    params: Result<Query<BranchesParams>, QueryRejection>,
) -> Response {
    // A query that does not parse (a repeated `q`, a `from` that is not a number) is the first page of every branch.
    let params = params.map(|Query(params)| params).unwrap_or_default();
    branches_page(&portal, session.as_deref(), &id, params, Deleted::default()).await
}

/// Deletes the merged branches the confirmation listed, in one call, and shows the page with a result for each. The
/// form carries the merge request, name and id of each, in that order; only the id of the request is sent to review.
async fn delete_merged(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    params: Result<Query<BranchesParams>, QueryRejection>,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let values = |key: &str| -> Vec<String> {
        form.iter()
            .filter(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
            .collect()
    };
    let csrf = values("csrf");
    if let Some(refusal) = checked(
        &portal,
        &session,
        csrf.first().map(String::as_str),
        &id,
        "delete merged branches",
    )
    .await
    {
        return refusal;
    }
    let (requests, names, ids) = (values("mr"), values("branch"), values("id"));
    if requests.is_empty()
        || requests.len() > MAX_BRANCH_DELETIONS
        || names.len() != requests.len()
        || ids.len() != requests.len()
    {
        tracing::warn!("delete merged branches of {id} refused: the form does not list 1 to 50 branches");
        return StatusCode::BAD_REQUEST.into_response();
    }
    let token = session.login.lock().await.access_token.clone();
    let sent = portal.gateway.review(&token).delete_source_branches(&requests).await;
    let mut deleted = Deleted::default();
    match sent {
        Ok(answers) => deleted.result = Some(result_panel(&requests, &names, &ids, &answers)),
        Err(error) => {
            tracing::warn!("delete merged branches of {id}: {error}");
            deleted.notice = Some(match &error {
                // The request may have reached review: any of the branches may be deleted.
                OpError::Unavailable(_) | OpError::Failed(_) => Notice::new("warn", UNCONFIRMED),
                OpError::Forbidden(_) => Notice::new("err", "Deleting a branch needs write access to this repository."),
                OpError::Invalid(reason) => Notice::new("err", sentence(reason)),
                _ => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
            });
        }
    }
    let mut params = params.map(|Query(params)| params).unwrap_or_default();
    params.confirm = None;
    branches_page(&portal, Some(&session), &id, params, deleted).await
}

/// A row per branch asked, in order; a request the answer leaves out may have been deleted.
fn result_panel(
    requests: &[String],
    names: &[String],
    ids: &[String],
    answers: &[SourceBranchDeletion],
) -> ResultPanel {
    let mut restore = Vec::new();
    let mut gone = 0;
    let rows = requests
        .iter()
        .zip(names.iter().zip(ids))
        .map(|(request, (name, id))| {
            let unanswered = SourceBranchDeletion {
                result: "unknown".to_string(),
                ..SourceBranchDeletion::default()
            };
            let answer = answers
                .iter()
                .find(|a| a.merge_request_id.eq_ignore_ascii_case(request))
                .unwrap_or(&unanswered);
            if source_branch::deleted(&answer.result) {
                gone += 1;
                if let Some(command) = source_branch::restore_command(name, id) {
                    if !restore.is_empty() {
                        restore.push(source_branch::plain(", "));
                    }
                    restore.push(source_branch::mono(command));
                }
            }
            ResultRow {
                name: name.clone(),
                outcome: source_branch::outcome(answer),
            }
        })
        .collect();
    if !restore.is_empty() {
        let lead = if gone == 1 {
            "To bring the deleted one back: "
        } else {
            "To bring the deleted ones back: "
        };
        restore.insert(0, source_branch::plain(lead));
        restore.push(source_branch::plain(format!(". {}", source_branch::ANOTHER_BRANCH)));
    }
    ResultPanel {
        title: format!("{gone} of {} deleted", requests.len()),
        rows,
        restore,
    }
}

/// The latest merged merge request of each of `ids`, branch ids, as `session`'s user, or publicly without one; none
/// when there is nothing to ask, or the read fails or runs late (a gateway without the op), so the page shows none.
async fn merged_sources(
    portal: &Portal,
    bearer: Option<&str>,
    repository: &str,
    ids: &[String],
) -> Option<HashMap<String, MergedSource>> {
    if ids.is_empty() {
        return None;
    }
    let review = portal.gateway.review_as(bearer);
    let found = read_budget::within(
        COUNT_BUDGET,
        "the merged merge requests of the branches",
        review.merged_by_source(repository, ids),
    )
    .await?;
    Some(found.into_iter().map(|m| (m.branch.clone(), m)).collect())
}

async fn branches_page(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    params: BranchesParams,
    deleted: Deleted,
) -> Response {
    let confirm = params.confirm.as_deref() == Some(DELETE_MERGED_DIALOG);
    let query = params.q.unwrap_or_default();
    let show = match pages_history::Show::parse(params.show.as_deref().unwrap_or_default()) {
        pages_history::Show::Mine if session.is_none() => pages_history::Show::All,
        show => show,
    };
    let from = params.from.unwrap_or(0);
    let built =
        async {
            let opened = open(portal, session, id).await?;
            let now = now_ms();
            let needle = query.trim().to_lowercase();
            let listed: Vec<&Branch> = opened
                .branches
                .entries
                .iter()
                .filter(|branch| needle.is_empty() || branch.name.to_lowercase().contains(&needle))
                .collect();
            let mine = |branch: &Branch| {
                session.is_some_and(|s| !branch.creator.is_empty() && branch.creator.eq_ignore_ascii_case(&s.user_id))
            };
            // Past HEAD_SCAN_CAP the list is not sorted by age: no Active or Stale segment, and a link to one lists all.
            let aged = listed.len() <= HEAD_SCAN_CAP;
            let show = if aged {
                show
            } else {
                match show {
                    pages_history::Show::Active | pages_history::Show::Stale => pages_history::Show::All,
                    show => show,
                }
            };
            let repository = RepositoryId::parse(id).map(|id| id.hex()).unwrap_or_default();
            let deadline = tokio::time::Instant::now() + READS_TIME;
            let (repo, default) = (&opened.repo, &opened.default_branch);
            // Active and Stale read the head of every branch the filter keeps: the page's reads when the segment needs
            // them to pick its rows, a count under COUNT_BUDGET otherwise, read beside the page's own rows; none past
            // HEAD_SCAN_CAP.
            let (heads, selected, divergences, late, open_sources) =
                if matches!(show, pages_history::Show::Active | pages_history::Show::Stale) {
                    let reads = listed.iter().map(|branch| head_of(repo, branch)).collect();
                    let ((heads, late), open_sources) =
                        tokio::join!(heads_by(reads, deadline), merge_requests(portal, session, &repository));
                    let wanted = show == pages_history::Show::Stale;
                    let selected: Vec<usize> = (0..listed.len())
                .filter(|&i| matches!(&heads[i], Ok(Some(revision)) if pages_history::stale(revision, now) == wanted))
                .collect();
                    let shown = selected
                        .iter()
                        .skip(from)
                        .take(BRANCH_PAGE)
                        .map(|&i| divergence_of(repo, listed[i], default))
                        .collect();
                    let (mut divergences, late_moves) = gather(shown, deadline).await;
                    divergences.resize_with(selected.len().saturating_sub(from).min(BRANCH_PAGE), || None);
                    (heads, selected, divergences, late || late_moves, open_sources)
                } else {
                    let selected: Vec<usize> = (0..listed.len())
                        .filter(|&i| show != pages_history::Show::Mine || mine(listed[i]))
                        .collect();
                    let shown: Vec<usize> = selected.iter().skip(from).take(BRANCH_PAGE).copied().collect();
                    let details = shown
                        .iter()
                        .map(|&i| {
                            let branch = listed[i];
                            async move { tokio::join!(head_of(repo, branch), divergence_of(repo, branch, default)) }
                        })
                        .collect();
                    let others: Vec<usize> = if aged {
                        (0..listed.len()).filter(|i| !shown.contains(i)).collect()
                    } else {
                        Vec::new()
                    };
                    let counting = others.iter().map(|&i| head_of(repo, listed[i])).collect();
                    let ((mut details, late), (counted, _), open_sources) = tokio::join!(
                        gather(details, deadline),
                        heads_by(counting, tokio::time::Instant::now() + COUNT_BUDGET),
                        merge_requests(portal, session, &repository),
                    );
                    details.resize_with(shown.len(), || (Err(()), None));
                    let mut heads: Vec<HeadRead> = (0..listed.len()).map(|_| Err(())).collect();
                    for (i, head) in others.into_iter().zip(counted) {
                        heads[i] = head;
                    }
                    let mut divergences = Vec::with_capacity(shown.len());
                    for (i, (head, divergence)) in shown.into_iter().zip(details) {
                        heads[i] = head;
                        divergences.push(divergence);
                    }
                    (heads, selected, divergences, late, open_sources)
                };
            let unread = if matches!(show, pages_history::Show::Active | pages_history::Show::Stale) {
                heads.iter().filter(|head| head.is_err()).count()
            } else {
                0
            };
            let activity = activity(&heads, now).filter(|_| aged);
            if aged && activity.is_none() {
                read_budget::missed("the Active and Stale counts");
            }
            // The page's own notice says what the deadline left out; the shell's banner marks the page partial too.
            if late {
                read_budget::late("the branches' heads and movement", READS_TIME);
            }
            let counts = BranchCounts {
                all: listed.len(),
                mine: session.map(|_| listed.iter().filter(|branch| mine(branch)).count()),
                active: activity.map(|(active, _)| active),
                stale: activity.map(|(_, stale)| stale),
                aged,
            };
            let shown: Vec<usize> = selected.iter().skip(from).take(BRANCH_PAGE).copied().collect();
            let inputs = shown
                .iter()
                .zip(&divergences)
                .map(|(&i, divergence)| BranchInput {
                    branch: listed[i],
                    head: heads[i].as_ref().ok().and_then(Option::as_ref),
                    divergence: *divergence,
                })
                .collect::<Vec<_>>();
            let authors = inputs
                .iter()
                .filter_map(|input| input.head)
                .map(|r| r.created_by.as_str());
            let names = opened.accounts(portal, session).await.names(authors).await;
            let asked: Vec<String> = shown
                .iter()
                .filter(|&&i| listed[i].id != default.id)
                .map(|&i| pages_history::hex(&listed[i].id))
                // Review refuses the whole call for one malformed id.
                .filter(|id| branch_names::branch_id(id).is_some())
                .collect();
            let bearer = opened.bearer(session).await;
            let merged = merged_sources(portal, bearer.as_deref(), &repository, &asked).await;
            Ok::<_, BrowseError>(pages_history::branches(BranchesInput {
                user: signed_in(portal, session).await,
                repo: opened.view(portal),
                default,
                inputs: &inputs,
                query: &query,
                show,
                counts,
                total: selected.len(),
                from,
                unread,
                cut: opened.branches.cut,
                late,
                names: &names,
                merge_requests: open_sources.as_ref(),
                merged: merged.as_ref(),
                may_delete: bearer.is_some() && opened.writes(),
                confirm,
                result: deleted.result,
                notice: deleted.notice,
                now_ms: now,
            }))
        }
        .await;
    match built {
        Ok(model) => page(portal, "branches.html", &model),
        Err(error) => failed(portal, session, &error).await,
    }
}

#[cfg(test)]
#[path = "revision_comments_tests.rs"]
mod revision_comments_tests;
#[cfg(test)]
#[path = "history_pages_tests.rs"]
mod tests;
