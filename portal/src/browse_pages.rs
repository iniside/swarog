//! The browse routes: the repositories list `/repositories`, a repository's folders and its files, and Home `/`. Each page reads
//! through [`Repo`] (one token per repository, the session's or the anonymous client's), builds a
//! model in [`crate::pages`] and renders it; a Lore failure becomes the D6 page.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Router};
use lore_wire::lore::model::v1::Branch;
use lore_wire::lore::thin_client::v1::{NodeType, TreeNode};
use serde::{Deserialize, Serialize};
use tonic::codegen::Bytes;

use crate::branch_switch::{open_on, refused, view_at, Opening};
use crate::file_highlight;
use crate::file_types::{self, Serve};
use crate::gateway::inbox::InboxFilter;
use crate::gateway::review::{ListFilter, Review, StateCounts, MAX_COUNTED_REPOSITORIES};
use crate::gateway::tracker_types::Project;
use crate::gateway::{owned_by, Lock, OpError};
use crate::history_pages;
use crate::home_pages;
use crate::lock_release::{self, Current};
use crate::lore::browse::{self, not_found, BrowseError, Repo};
use crate::lore::content::Content;
use crate::lore::history::RevisionRef;
use crate::lore::locks::lock_path;
use crate::lore::{
    unpushed, BranchQuery, ListedRepository, Listing, Lookup, RepositoryId, Tree, TreeQuery, LISTING_CAP,
};
use crate::merge_request_pages::{query_value, token};
use crate::notifications_pages;
use crate::pages::{self, FileInput, FolderInput, Lockable, PinView, RepoView, StateKind};
use crate::pages_history::unhex;
use crate::read_budget;
use crate::request_id;
use crate::session::Session;
use crate::shell;
use crate::tracker_pages::{project_not_found, valid_project_key};
use crate::views::{Accounts, Bell, User, BELL_ROWS};
use crate::Portal;

/// The browse routes, behind the session layer `main` picks.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/repositories", get(repositories))
        .route("/r/{id}", get(root))
        .route("/r/{id}/tree/{*path}", get(folder))
        .route("/r/{id}/blob/{*path}", get(file))
        .route("/r/{id}/raw/{*path}", get(raw))
        .route("/r/{id}/download/{*path}", get(download))
        .merge(history_pages::routes())
        .merge(home_pages::routes())
}

/// The shell's user: the session's, none for an anonymous visitor, who costs no call. A signed-in user carries the
/// inbox's unread count and the bell's popover, the newest [`BELL_ROWS`] unread rows, from one `notifications.list`
/// read (unread rows only), sent once; a failed read hides the count, draws the bell as a plain link, marks the page
/// partial and never fails it. A page that lists the inbox itself takes its count from that list instead. The user carries the
/// sidebar's [`shell::counts`] too, read beside that inbox read.
pub(crate) async fn signed_in(portal: &Portal, session: Option<&Session>) -> Option<User> {
    let session = session?;
    let token = token(session).await;
    let filter = InboxFilter {
        unread_only: true,
        ..InboxFilter::default()
    };
    let inbox = portal.gateway.inbox(&token);
    let (listed, counts) = tokio::join!(inbox.list(&filter, "", BELL_ROWS), shell::counts(portal, session));
    let (unread, bell) = match listed {
        Ok(listed) => {
            let now = now_ms();
            let rows = listed
                .items
                .into_iter()
                .take(BELL_ROWS as usize)
                .map(|n| notifications_pages::bell(n, now))
                .collect();
            (
                Some(listed.unread),
                Some(Bell {
                    rows,
                    newest: listed.newest,
                }),
            )
        }
        Err(error) => {
            read_budget::failed(&format!("the unread count of {}", session.user_id), &error);
            (None, None)
        }
    };
    Some(
        User::new(&session.handle, &session.csrf)
            .with_profile_name(session.profile_name())
            .with_unread(unread)
            .with_bell(bell)
            .with_counts(counts),
    )
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The page `template` renders over `model`; one that does not render is the Failed state page ([`render_failed`]).
pub(crate) fn page(portal: &Portal, template: &str, model: &impl Serialize) -> Response {
    match portal.views.render(template, model) {
        Ok(html) => Html(html).into_response(),
        Err(error) => {
            tracing::error!("render {template}: {error:#}");
            render_failed(&portal.views, STATE_TEMPLATE)
        }
    }
}

/// The state page's template.
pub(crate) const STATE_TEMPLATE: &str = "state.html";

/// The answer to a page that did not render: the Failed state page `state` renders, naming the 500 and the request
/// id, in a signed-out shell (the model that failed is not read for its user); a plain-text body naming them when
/// `state` does not render either.
pub(crate) fn render_failed(views: &crate::views::Views, state: &str) -> Response {
    let status = StatusCode::INTERNAL_SERVER_ERROR;
    let request = request_id::current();
    let id = request
        .as_ref()
        .map(|tag| format!(" Request id req:{}.", tag.id))
        .unwrap_or_default();
    let page = pages::state(None, StateKind::Failed).failed_with(status.as_u16(), request);
    match views.render(state, &page) {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            tracing::error!("render the error page {state}: {error:#}");
            (
                status,
                format!(
                    "This page could not be shown. The request failed with {}.{id}",
                    status.as_u16()
                ),
            )
                .into_response()
        }
    }
}

/// The page D6 names for `error`; nothing of the error but its class reaches the browser.
pub(crate) async fn failed(portal: &Portal, session: Option<&Session>, error: &BrowseError) -> Response {
    let (status, kind) = match error {
        BrowseError::NotFound => (StatusCode::NOT_FOUND, StateKind::NotFound),
        BrowseError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, StateKind::Unavailable),
        BrowseError::Failed(_) => (StatusCode::INTERNAL_SERVER_ERROR, StateKind::Failed),
        BrowseError::PastCut => (StatusCode::NOT_FOUND, StateKind::PastCut),
    };
    match error {
        BrowseError::PastCut => tracing::info!("a Lore page answered: {error}"),
        _ => tracing::warn!("a Lore page failed: {error}"),
    }
    state_page(portal, session, kind, status).await
}

/// The state page of `kind`, answered with `status` once it rendered; an unavailable or failed page names the
/// status code and the request id, a refusal (Cannot serve) does not.
async fn state_page(portal: &Portal, session: Option<&Session>, kind: StateKind, status: StatusCode) -> Response {
    let mut state = pages::state(signed_in(portal, session).await, kind);
    if matches!(kind, StateKind::Unavailable | StateKind::Failed) {
        state = state.failed_with(status.as_u16(), request_id::current());
    }
    let mut response = page(portal, "state.html", &state);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

/// A folder or file path from the URL: no empty, `.` or `..` segment, no control character.
fn clean(path: &str) -> Option<String> {
    let path = path.trim_end_matches('/');
    let ok = !path.is_empty()
        && path.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
        && !path.chars().any(char::is_control);
    ok.then(|| path.to_string())
}

/// The text a file's bytes are (D7): valid UTF-8 with no NUL; the bytes back when they are not.
pub(crate) fn text(bytes: Vec<u8>) -> Result<String, Vec<u8>> {
    match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok(text),
        Ok(text) => Err(text.into_bytes()),
        Err(error) => Err(error.into_bytes()),
    }
}

#[derive(Deserialize)]
struct RepositoriesParams {
    /// The toolbar's filter on name and description.
    q: Option<String>,
}

async fn repositories(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    params: Result<Query<RepositoriesParams>, QueryRejection>,
) -> Response {
    // A query that does not parse (a repeated `q`, say) filters nothing: the list page always renders.
    let filter = params.ok().and_then(|Query(params)| params.q).unwrap_or_default();
    match browse::repositories(&portal, session.as_deref()).await {
        Ok(listed) => {
            let filter = filter.as_str();
            let ids: Vec<String> = pages::matching(&listed.listing, filter)
                .iter()
                .map(|r| r.id.hex())
                .collect();
            let open = open_counts(&portal, session.as_deref(), &ids).await;
            let model = pages::repositories(
                signed_in(&portal, session.as_deref()).await,
                &listed.listing,
                listed.visibility_known,
                filter,
                &open,
                now_ms(),
            );
            page(&portal, "repositories.html", &model)
        }
        Err(error) => failed(&portal, session.as_deref(), &error).await,
    }
}

/// A repository opened for one page: what the user may read, the repository's own listing entry,
/// its branches, its default branch and the branch the page reads.
pub(crate) struct Opened<'a> {
    pub(crate) repo: Repo<'a>,
    pub(crate) known: Vec<ListedRepository>,
    listed: ListedRepository,
    visibility_known: bool,
    pub(crate) branches: Listing<Branch>,
    pub(crate) default_branch: Branch,
    /// The branch the page reads: the default branch unless the page asked for another ([`open_on`]).
    pub(crate) branch: Branch,
    /// What the Merge requests tab counts.
    pub(crate) merge_requests: Option<i64>,
    /// The linked tracker project, when readable.
    pub(crate) project: Option<Project>,
    /// The revision a Files tab page reads in place of the branch's head (`?rev=`, [`open_files`]); none on the head.
    pinned: Option<Pinned>,
}

/// A revision a Files tab page is pinned to: the signature its tree requests name and the number it is shown by.
struct Pinned {
    signature: Bytes,
    number: u64,
}

/// [`open_counting`] with the Merge requests tab's count read.
pub(crate) async fn open<'a>(
    portal: &'a Portal,
    session: Option<&Session>,
    id: &str,
) -> Result<Opened<'a>, BrowseError> {
    open_counting(portal, session, id, true).await
}

/// Opens repository `id` for one page; `count` reads the open merge requests its Merge requests tab counts. The
/// linked project is read best-effort ([`linked_project`]).
pub(crate) async fn open_counting<'a>(
    portal: &'a Portal,
    session: Option<&Session>,
    id: &str,
    count: bool,
) -> Result<Opened<'a>, BrowseError> {
    Ok(open_reading(portal, session, id, count, false).await?.0)
}

/// Why a repository's tracker page did not open: the repository's own read failed, or the read of its project did.
pub(crate) enum TrackerOpening {
    Repository(BrowseError),
    Tracker(OpError),
}

impl TrackerOpening {
    /// The page the failure answers: the repository's state page, the tracker's Not found page when the repository
    /// has no project the caller reads, or the state page of the tracker's error.
    pub(crate) async fn answer(self, portal: &Portal, session: Option<&Session>) -> Response {
        match self {
            TrackerOpening::Repository(error) => failed(portal, session, &error).await,
            TrackerOpening::Tracker(OpError::NotFound) => project_not_found(portal, signed_in(portal, session).await),
            TrackerOpening::Tracker(error) => failed(portal, session, &BrowseError::from(error)).await,
        }
    }
}

/// Repository `id` opened for a `/r/{id}` tracker page with its project, which the page needs: unlike the Files page's
/// best-effort read, a failed project read fails the page as the tracker's error, and a repository with no project
/// the caller reads is the tracker's Not found.
pub(crate) async fn open_with_project<'a>(
    portal: &'a Portal,
    session: Option<&Session>,
    id: &str,
) -> Result<(Opened<'a>, Project), TrackerOpening> {
    let (opened, read) = open_reading(portal, session, id, true, true)
        .await
        .map_err(TrackerOpening::Repository)?;
    match read {
        Ok(Some(project)) if valid_project_key(&project.key) => Ok((opened, project)),
        Ok(Some(project)) => {
            let error = format!("tracker.projectByRepository answered invalid key {:?}", project.key);
            Err(TrackerOpening::Repository(BrowseError::Failed(error)))
        }
        Ok(None) => Err(TrackerOpening::Tracker(OpError::NotFound)),
        Err(error) => Err(TrackerOpening::Tracker(error)),
    }
}

/// Opens repository `id` with its linked project's read: `required` passes the read's error on beside the opened
/// repository, otherwise the read is [`linked_project`]'s and never fails.
async fn open_reading<'a>(
    portal: &'a Portal,
    session: Option<&Session>,
    id: &str,
    count: bool,
    required: bool,
) -> Result<(Opened<'a>, Result<Option<Project>, OpError>), BrowseError> {
    let Some(id) = RepositoryId::parse(id) else {
        tracing::warn!("the repository id {id:?} in the URL is not a repository id");
        return Err(BrowseError::NotFound);
    };
    let browse::Repositories {
        listing,
        visibility_known,
    } = browse::repositories(portal, session).await?;
    let known = listing.entries;
    let Some(mut listed) = known.iter().find(|r| r.id == id).cloned() else {
        tracing::warn!(
            "repository {} is not among the {} repositories listed for this user",
            id.hex(),
            known.len()
        );
        return Err(BrowseError::NotFound);
    };
    let hex = id.hex();
    let repo = Repo::open(portal, session, id, Instant::now()).await?;
    // A row of a repository lorehub keeps no default branch for (a CLI or admin create): loreserver's record names it.
    if listed.default_branch.is_empty() {
        let record = repo.record().await?;
        listed.description = record.description;
        listed.default_branch = record.default_branch;
    }
    let token = match session {
        Some(session) => Some(session_token(session).await),
        None => None,
    };
    let counted = async {
        match token.as_deref() {
            Some(token) if count => open_merge_requests(portal, token, &hex).await,
            _ => None,
        }
    };
    let linked = async {
        if required {
            portal
                .gateway
                .tracker(token.as_deref())
                .project_by_repository(&hex)
                .await
                .map(Some)
        } else {
            Ok(linked_project(portal, token.as_deref(), &hex).await)
        }
    };
    let (branches, merge_requests, read) = tokio::join!(repo.branches(), counted, linked);
    let branches = branches?;
    let default_branch = repo.branch(BranchQuery::Name(listed.default_branch.clone())).await?;
    let branch = default_branch.clone();
    let project = read
        .as_ref()
        .ok()
        .cloned()
        .flatten()
        .filter(|project| valid_project_key(&project.key));
    let opened = Opened {
        repo,
        known,
        listed,
        visibility_known,
        branches,
        default_branch,
        branch,
        merge_requests,
        project,
        pinned: None,
    };
    Ok((opened, read))
}

async fn linked_project(portal: &Portal, bearer: Option<&str>, hex: &str) -> Option<Project> {
    let tracker = portal.gateway.tracker(bearer);
    let found = read_budget::within(COUNT_BUDGET, "the linked tracker project", async {
        match tracker.project_by_repository(hex).await {
            Ok(project) => Ok(Some(project)),
            Err(OpError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    });
    found.await.flatten()
}

/// The query of a Files tab page: the branch it reads, and the revision (its signature in hex) it reads instead of
/// that branch's head. With both, `rev` is what the page reads and `branch` the branch its links back name.
#[derive(Default, Deserialize)]
struct FilesParam {
    branch: Option<String>,
    rev: Option<String>,
    /// Why a release from a file page's lockbox did not happen ([`lock_release::banner`]).
    release: Option<String>,
    /// Why a lock from a file page's lockbox was not taken ([`lock_release::lock_banner`]).
    lock: Option<String>,
}

/// Repository `id` opened for a Files tab page on `params`' branch ([`open_on`]), pinned to its revision when it
/// names one. A `rev` that is not hex is Not found before any call; one the repository does not hold is Not found
/// from its `RevisionInfo`, before any tree or content read. Locks belong to a branch, not to a revision, so a
/// pinned page reads none.
async fn open_files<'a>(
    portal: &'a Portal,
    session: Option<&Session>,
    id: &str,
    params: &FilesParam,
) -> Result<Opened<'a>, Opening> {
    let signature = match params.rev.as_deref().filter(|rev| !rev.is_empty()) {
        None => None,
        Some(rev) => match unhex(rev).filter(|bytes| !unpushed(bytes)) {
            Some(bytes) => Some(Bytes::from(bytes)),
            None => return Err(not_found(format_args!("the revision {rev:?} in the URL is not a revision id")).into()),
        },
    };
    let mut opened = open_on(portal, session, id, params.branch.as_deref(), "").await?;
    if let Some(signature) = signature {
        let revision = opened.repo.revision(RevisionRef::Signature(signature.clone())).await?;
        opened.pinned = Some(Pinned {
            signature,
            number: revision.number,
        });
    }
    Ok(opened)
}

/// How long a page waits for a count it decorates with: its open merge request counts (a repository's Merge requests
/// tab, the repositories list's column) and the my locks page's count of the repositories the user reads; the page
/// renders without a count that misses it.
pub(crate) const COUNT_BUDGET: Duration = Duration::from_secs(1);

const _: () = assert!(
    LISTING_CAP <= MAX_COUNTED_REPOSITORIES,
    "one review.openCounts call names every listed row"
);

async fn session_token(session: &Session) -> String {
    session.login.lock().await.access_token.clone()
}

/// The open merge requests of each repository in `ids` (hex) the session's user may read, in one `review.openCounts`
/// call that lasts [`COUNT_BUDGET`] at most; a repository the answer leaves out has no entry, and a failed or late call
/// leaves none. A visitor with no session has no user token for the review ops: no call, no entries.
pub(crate) async fn open_counts(portal: &Portal, session: Option<&Session>, ids: &[String]) -> HashMap<String, i64> {
    let Some(session) = session.filter(|_| !ids.is_empty()) else {
        return HashMap::new();
    };
    let token = session_token(session).await;
    let review = portal.gateway.review(&token);
    let counts = read_budget::within(
        COUNT_BUDGET,
        "the open merge requests of the listed repositories",
        review.open_counts(ids),
    )
    .await;
    counts
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.repository, c.open))
        .collect()
}

/// The open merge requests of repository `hex` the bearer's user may read; none when the read fails or outlasts
/// [`COUNT_BUDGET`].
async fn open_merge_requests(portal: &Portal, token: &str, hex: &str) -> Option<i64> {
    let filter = ListFilter {
        repository: hex,
        state: "open",
        ..ListFilter::default()
    };
    budgeted_counts(&portal.gateway.review(token), &filter)
        .await
        .map(|counts| counts.open + counts.draft)
}

/// The state counts of the merge requests `filter` keeps (`review.list`, one row read) within [`COUNT_BUDGET`]; none
/// when the read fails or runs late, so the page leaves the count out, never shows a wrong one, and is marked partial.
pub(crate) async fn budgeted_counts(review: &Review<'_>, filter: &ListFilter<'_>) -> Option<StateCounts> {
    let page = read_budget::within(COUNT_BUDGET, "a merge request count", review.list(filter, "", 1)).await?;
    Some(page.counts)
}

impl Opened<'_> {
    /// Whether the caller holds `admin` or `owner` on the repository.
    pub(crate) fn manages(&self) -> bool {
        self.listed.manages()
    }

    /// Whether the caller holds `owner` on the repository.
    pub(crate) fn owns(&self) -> bool {
        self.listed.owns()
    }

    /// Whether the caller holds `set-protected` on the repository.
    pub(crate) fn protects(&self) -> bool {
        self.listed.protects()
    }

    /// Whether the caller holds `write` on the repository.
    pub(crate) fn writes(&self) -> bool {
        self.listed.writes()
    }

    /// The bearer a gateway read for the page sends: `session`'s user's token, or none when the repository was
    /// opened with the anonymous client's token (no session, or one with no grant there), which makes the read the
    /// public op (`lorehub.publicLocks`), since the user's own op answers NotFound there.
    pub(crate) async fn bearer(&self, session: Option<&Session>) -> Option<String> {
        match session {
            Some(session) if !self.repo.opened_publicly() => Some(session.login.lock().await.access_token.clone()),
            _ => None,
        }
    }

    /// Where the page reads the account names it shows, as [`Opened::bearer`]: a page opened with the anonymous
    /// client's token reads none.
    pub(crate) async fn accounts<'p>(&self, portal: &'p Portal, session: Option<&Session>) -> Accounts<'p> {
        Accounts {
            gateway: &portal.gateway,
            bearer: self.bearer(session).await,
            repository: self.listed.id,
        }
    }

    /// Whether the caller pinned the repository (`lorehub.pinned`, one call): none without a session, on a page opened
    /// with the anonymous client's token (a pin needs the caller's own `read`), or when the read failed.
    pub(crate) async fn pin_state(&self, portal: &Portal, session: Option<&Session>) -> Option<bool> {
        let bearer = self.bearer(session).await?;
        match portal.gateway.pinned(&bearer).await {
            Ok(pins) => Some(pins.iter().any(|pin| pin.id == self.listed.id)),
            Err(error) => {
                read_budget::failed(
                    &format!("the pins of the head of repository {}", self.listed.id.hex()),
                    &error,
                );
                None
            }
        }
    }

    /// Whether the anonymous client's list names the repository: the visibility the page shows.
    pub(crate) fn public(&self) -> bool {
        self.listed.public
    }

    /// Whether [`Opened::public`] is loreserver's answer: a row the public list named is public;
    /// one it did not is private only when that list was read whole.
    pub(crate) fn visibility_known(&self) -> bool {
        self.listed.public || self.visibility_known
    }

    pub(crate) fn view(&self, portal: &Portal) -> RepoView {
        let mut view = RepoView::new(&self.listed, &self.branches, &portal.config.clone_host);
        view.merge_requests = self.merge_requests;
        if self.project.is_some() {
            view.tracker_issues = Some(format!("{}/issues", view.href));
            view.tracker_docs = Some(format!("{}/docs", view.href));
        }
        view.device = format!("{}/device", portal.config.issuer.as_str().trim_end_matches('/'));
        if !self.on_default() {
            view.branch = self.branch.name.clone();
            view.branch_on = format!("?branch={}", query_value(&self.branch.name));
            view.on = view.branch_on.clone();
        }
        if let Some(pinned) = &self.pinned {
            view.revision = Some(pinned.number);
            view.on = view.pinned_query(&pinned.signature);
        }
        view
    }

    /// Whether the page reads the default branch.
    fn on_default(&self) -> bool {
        self.branch.id == self.default_branch.id
    }

    /// Whether nothing was pushed to the branch the page reads: it names no revision.
    fn unpushed(&self) -> bool {
        unpushed(&self.branch.latest)
    }

    /// The quick start of a repository nothing was pushed to (its default branch is [`Opened::unpushed`]): the page
    /// every Files tab path of the default branch answers there, with the repository's header and tabs, before any
    /// tree request.
    async fn empty(&self, portal: &Portal, session: Option<&Session>) -> Option<Built> {
        if !self.is_empty() {
            return None;
        }
        Some(Built::Empty(pages::empty(
            signed_in(portal, session).await,
            self.view(portal),
            &portal.config.clone_host,
        )))
    }

    /// Whether the page reads the default branch's head with nothing pushed to it: [`Opened::empty`]'s page.
    fn is_empty(&self) -> bool {
        self.pinned.is_none() && self.unpushed() && self.on_default()
    }

    /// The query of one folder level of the revision pinned when the page opened, with each entry's
    /// last revision. Every tree request of a page names the revision the page's branch's `latest`
    /// named when the page opened it, so a push between two requests cannot hand a later one another
    /// tree: one whose own directory became a mount would stream the linked repository's links as
    /// this one's. loreserver refuses the tree of a zeroed revision, and every Files tab path of the
    /// default branch answers [`Opened::empty`] before it asks for one: a query of an unpushed default
    /// branch is a bug, refused as [`BrowseError::Failed`], and one of another unpushed branch is
    /// [`BrowseError::NotFound`], both with no request made. A page pinned to a revision ([`open_files`]) names that
    /// revision instead.
    fn query(&self, folder: &Reached) -> Result<TreeQuery, BrowseError> {
        if let Some(pinned) = &self.pinned {
            return Ok(TreeQuery {
                revision: pinned.signature.clone(),
                path_prefix: (!folder.0.is_empty()).then(|| folder.0.clone()),
                last_revision: true,
            });
        }
        if self.unpushed() && self.on_default() {
            return Err(BrowseError::Failed(
                "a tree query of a default branch nothing was pushed to".into(),
            ));
        }
        if self.unpushed() {
            return Err(not_found(format_args!(
                "nothing was pushed to branch {:?}",
                self.branch.name
            )));
        }
        Ok(TreeQuery {
            revision: self.branch.latest.clone(),
            path_prefix: (!folder.0.is_empty()).then(|| folder.0.clone()),
            last_revision: true,
        })
    }

    /// `folder` of the revision pinned when the page opened, reached from the root one own directory at a time:
    /// each level is read only once its parent listed it as a directory of this repository, so no
    /// request names a prefix under a link mount (D12 Q19). loreserver walks such a prefix inside
    /// the linked repository and never streams the mount, so a stream could not tell its nodes from
    /// the repository's own. A segment that is a mount, a linked node, a file or missing is
    /// [`BrowseError::NotFound`]; one its parent's level is too large to search for is
    /// [`BrowseError::PastCut`] (D12 Q24).
    async fn reach(&self, folder: &str) -> Result<Reached, BrowseError> {
        let mut reached = Reached(String::new());
        if folder.is_empty() {
            return Ok(reached);
        }
        for (end, _) in folder.match_indices('/').chain([(folder.len(), "")]) {
            let path = &folder[..end];
            let own_dir = |node: &TreeNode| node.node_type == NodeType::Directory as i32 && node.path == path;
            match self.repo.find(self.query(&reached)?, own_dir).await? {
                Lookup::Found(_) => reached = Reached(path.to_string()),
                Lookup::Missing => return Err(not_found(format_args!("no folder {path:?} in the tree"))),
                Lookup::TooLarge => return Err(BrowseError::PastCut),
            }
        }
        Ok(reached)
    }

    /// One folder level of the revision pinned when the page opened, with each entry's last revision.
    async fn level(&self, folder: &Reached) -> Result<Tree, BrowseError> {
        self.repo.tree(self.query(folder)?).await
    }

    /// The first node `wanted` accepts in `folder`'s level, searched past the cut a listing
    /// stops at (D11 Q9 caps what a listing shows, not which file a URL reaches); see
    /// [`crate::lore::Lore::find`].
    async fn find(&self, folder: &Reached, wanted: impl Fn(&TreeNode) -> bool) -> Result<Lookup, BrowseError> {
        self.repo.find(self.query(folder)?, wanted).await
    }
}

/// A folder [`Opened::reach`] reached: the root, or a directory of this repository whose every
/// ancestor is one. The only path a tree request names.
struct Reached(String);

async fn root(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
    Query(params): Query<FilesParam>,
) -> Response {
    folder_page(&portal, session.as_deref(), &id, "", &params).await
}

async fn folder(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
) -> Response {
    match clean(&path) {
        Some(path) => folder_page(&portal, session.as_deref(), &id, &path, &params).await,
        None => {
            let error = not_found(format_args!("the folder path {path:?} is not clean"));
            failed(&portal, session.as_deref(), &error).await
        }
    }
}

async fn folder_page(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    folder: &str,
    params: &FilesParam,
) -> Response {
    let built: Result<Built, Opening> = async {
        let opened = open_files(portal, session, id, params).await?;
        if let Some(empty) = opened.empty(portal, session).await {
            return Ok(empty);
        }
        let tree = opened.level(&opened.reach(folder).await?).await?;
        if !folder.is_empty() && tree.listing.entries.is_empty() {
            return Err(not_found(format_args!("the folder {folder:?} lists no entries")).into());
        }
        // Only the listed entries are looked at for a README: searching a cut level past its cut
        // would cost every view of the folder a scan of the whole level. A README that cannot be
        // read leaves the folder without one and marks the page partial; it never fails the page.
        let readme_node = pages::readme_node(&tree);
        let mut readme = None;
        if let Some(address) = readme_node.and_then(|n| n.address.clone()) {
            match opened.repo.content(address).await {
                Ok(Content::Bytes(bytes)) => readme = text(bytes).ok(),
                Ok(_) => {}
                Err(error) => read_budget::failed("the README", &error),
            }
        }
        let accounts = opened.accounts(portal, session).await;
        // The root page's head draws the Pin / Unpin form, so it also reads the caller's pins.
        let pin_state = async {
            if folder.is_empty() {
                opened.pin_state(portal, session).await
            } else {
                None
            }
        };
        let (names, pinned) = tokio::join!(accounts.names(pages::authors(&tree)), pin_state);
        let route = if folder.is_empty() {
            String::new()
        } else {
            format!("/tree/{}", pages::encode_path(folder))
        };
        let mut repo = view_at(&opened, portal, &route);
        repo.pin = pinned.map(|pinned| PinView {
            pinned,
            back: repo.link(""),
        });
        let page = pages::files(FolderInput {
            user: signed_in(portal, session).await,
            repo,
            folder,
            tree: &tree,
            known: &opened.known,
            readme_node,
            readme: readme.as_deref(),
            names: &names,
            now_ms: now_ms(),
        });
        Ok(Built::Files(
            if folder.is_empty() {
                "repo-files.html"
            } else {
                "repo-folder.html"
            },
            page,
        ))
    }
    .await;
    answer(portal, session, built).await
}

async fn file(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
) -> Response {
    let Some(path) = clean(&path) else {
        let error = not_found(format_args!("the file path {path:?} is not clean"));
        return failed(&portal, session.as_deref(), &error).await;
    };
    let built: Result<Built, Opening> = async {
        let opened = open_files(&portal, session.as_deref(), &id, &params).await?;
        if let Some(empty) = opened.empty(&portal, session.as_deref()).await {
            return Ok(empty);
        }
        let (tree, node) = match locate(&opened, &path).await? {
            Located::File(tree, node) => (tree, node),
            // A link's text cannot tell a file from a folder, so a README's `[docs](docs)` names a
            // folder as a file: the folder's own page answers it.
            Located::Folder => {
                return Ok(Built::Folder(
                    opened
                        .view(&portal)
                        .link(&format!("/tree/{}", pages::encode_path(&path))),
                ))
            }
        };
        let (tree, node) = (&tree, &node);
        let address = node
            .address
            .clone()
            .ok_or_else(|| BrowseError::Failed("a file node has no address".into()))?;
        let route = format!("/blob/{}", pages::encode_path(&path));
        let shown = match opened.repo.content(address).await? {
            Content::Bytes(bytes) => text(bytes).map_err(|_| ("binary, not diffable as text", true)),
            Content::TooLarge { .. } => Err(("larger than 1 MiB, not shown as text", false)),
            Content::CannotPreview { .. } => Err((
                "not stored in a form the portal can preview (Oodle, or obliterated)",
                false,
            )),
        };
        // An asset page on a branch reads the locks loreserver holds; a pinned page shows no lockbox: a lock is held
        // on a branch, not on a revision. `None` inside: Query failed or ran late.
        let current = match (&shown, &opened.pinned) {
            (Err(_), None) => {
                Some(Current::read(opened.repo.query(opened.branch.id.clone(), Some(&path)), HashMap::new()).await)
            }
            _ => None,
        };
        // One `lorehub.users` read names the author and the holders of other users' locks.
        let viewer = session.as_deref().map(|s| s.user_id.as_str());
        let holders = current
            .iter()
            .flatten()
            .flat_map(|current| current.locks.iter().map(|held| held.owner.as_str()));
        let holders = holders.filter(|owner| viewer.is_none_or(|id| !owned_by(owner, id)));
        let ids: Vec<&str> = pages::author_of(tree, node).into_iter().chain(holders).collect();
        let names = opened.accounts(&portal, session.as_deref()).await.names(ids).await;
        let input = FileInput {
            user: signed_in(&portal, session.as_deref()).await,
            repo: view_at(&opened, &portal, &route),
            path: &path,
            tree,
            node,
            names: &names,
            now_ms: now_ms(),
        };
        let back = input.repo.link(&route);
        let (reason, whole) = match shown {
            Ok(text) => {
                let changed = file_highlight::changed_lines(&opened.repo, tree, node, &path, &text).await;
                return Ok(Built::Text(pages::file_text(input, &text, changed)));
            }
            Err(why) => why,
        };
        let lock = match current {
            None => None,
            Some(current) => {
                let held = match current {
                    Some(current) => Some(queried_locks(&opened, &current, &names)),
                    None => file_locks(&portal, &opened, session.as_deref(), &path).await,
                };
                let view = pages::lock_view(held.as_deref(), &path, viewer, now_ms());
                // Only a signed-in viewer may send a form: the lock routes take the session's token and CSRF token.
                Some(match session.is_some() {
                    true => view.with_forms(Lockable {
                        writes: opened.writes(),
                        manages: opened.manages(),
                        repository: &opened.listed.name,
                        branch: &opened.branch.name,
                        back,
                        banner: lock_release::banner(params.release.as_deref())
                            .or_else(|| lock_release::lock_banner(params.lock.as_deref())),
                    }),
                    false => view,
                })
            }
        };
        Ok(Built::Asset(pages::file_asset(input, reason, lock, whole)))
    }
    .await;
    answer(&portal, session.as_deref(), built).await
}

/// A file path's node in the revision the page of `opened` reads.
enum Located {
    /// The folder level that holds the file, read with attribution, or an empty tree for a file found past the
    /// level's cut, and the file's node.
    File(Tree, TreeNode),
    /// The path names a folder of this repository.
    Folder,
}

/// Finds `path` in the revision the page of `opened` reads. RevisionTree has no exact-node query (a `path_prefix`
/// naming a file is refused), so the file is found in its folder's level, and a cut level is searched on past its
/// cut; a node found there comes without attribution: the search asks for none (Lore::find). Both lookups return
/// only this repository's nodes, so a link mount or a linked node stays Not found.
async fn locate(opened: &Opened<'_>, path: &str) -> Result<Located, BrowseError> {
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let folder = opened.reach(folder).await?;
    let level = opened.level(&folder).await?;
    let in_level = pages::file_or_folder_node(&level, path).cloned();
    let (tree, node) = match in_level {
        Some(node) => (level, node),
        None if !level.listing.cut => return Err(not_found(format_args!("no file {path:?} in its folder"))),
        None => match opened
            .find(&folder, |node| pages::is_file_or_folder_at(node, path))
            .await?
        {
            Lookup::Found(node) => (Tree::default(), node),
            Lookup::Missing => return Err(not_found(format_args!("no file {path:?} in its folder past the cut"))),
            Lookup::TooLarge => return Err(BrowseError::PastCut),
        },
    };
    if node.node_type == NodeType::Directory as i32 {
        return Ok(Located::Folder);
    }
    Ok(Located::File(tree, node))
}

/// The file's content in the browser: text as `text/plain`, never as a page ([`file_types::served`]).
async fn raw(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
) -> Response {
    serve(&portal, session.as_deref(), &id, &path, &params, Serve::Raw).await
}

/// The file's content saved under its name.
async fn download(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
) -> Response {
    serve(&portal, session.as_deref(), &id, &path, &params, Serve::Download).await
}

/// [`content_of`] with `nosniff` on every answer, the error pages too, so no answer of these routes is sniffed.
async fn serve(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    path: &str,
    params: &FilesParam,
    how: Serve,
) -> Response {
    let mut response = content_of(portal, session, id, path, params, how).await;
    response
        .headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

/// The content of file `path` of repository `id` on the branch or revision `params` names, as the file page reads
/// it, served `how`. A folder, or a repository nothing was pushed to, is Not found; a file the portal cannot read
/// whole (past [`crate::lore::content::CONTENT_CAP`], or stored in a form the portal cannot read) is the state page saying so.
async fn content_of(
    portal: &Portal,
    session: Option<&Session>,
    id: &str,
    path: &str,
    params: &FilesParam,
    how: Serve,
) -> Response {
    let Some(path) = clean(path) else {
        let error = not_found(format_args!("the file path {path:?} is not clean"));
        return failed(portal, session, &error).await;
    };
    let served: Result<Option<Response>, Opening> = async {
        let opened = open_files(portal, session, id, params).await?;
        if opened.is_empty() {
            return Err(not_found(format_args!("nothing was pushed to repository {id}")).into());
        }
        let node = match locate(&opened, &path).await? {
            Located::File(_, node) => node,
            Located::Folder => return Err(not_found(format_args!("{path:?} is a folder, not a file")).into()),
        };
        let address = node
            .address
            .ok_or_else(|| BrowseError::Failed("a file node has no address".into()))?;
        Ok(match opened.repo.content(address).await? {
            Content::Bytes(bytes) => Some(match text(bytes) {
                Ok(text) => file_types::served(how, pages::base_name(&path), text.into_bytes(), true),
                Err(bytes) => file_types::served(how, pages::base_name(&path), bytes, false),
            }),
            Content::TooLarge { .. } | Content::CannotPreview { .. } => None,
        })
    }
    .await;
    match served {
        Ok(Some(response)) => response,
        Ok(None) => state_page(portal, session, StateKind::CannotServe, StatusCode::NOT_IMPLEMENTED).await,
        Err(opening) => refused(portal, session, opening).await,
    }
}

/// The most `lorehub.locks` pages the file page reads looking for its file's lock.
const LOCK_PAGES: usize = 10;

/// The locks on the file page's path loreserver's `Query` answered within [`COUNT_BUDGET`] (`current`), on the branch
/// the page of `opened` reads, so a lock taken or released from the page shows right after its redirect; their
/// holders named by the page's one `lorehub.users` read (`names`), a holder it did not name left unnamed ("Locked"),
/// never shown by id. When `Query` fails or runs late the page walks `lorehub.locks` ([`file_locks`]) instead, which
/// lags a lock or a release until the bridge reconciles.
fn queried_locks(opened: &Opened<'_>, current: &Current, names: &crate::views::Names) -> Vec<Lock> {
    let held = current.locks.iter().filter_map(|held| {
        let resource = held.resource.as_ref()?;
        Some(Lock {
            repository: String::new(),
            repository_name: String::new(),
            branch: opened.branch.name.clone(),
            stale: false,
            path: lock_path(&resource.description).to_string(),
            owner_id: held.owner.clone(),
            owner_handle: names.handle(&held.owner).unwrap_or_default().to_string(),
            locked_at: held.locked_at.as_ref().map(ToString::to_string),
        })
    });
    held.collect()
}

/// The locks on `path` on the branch the page of `opened` reads, read from `lorehub.locks` with [`Opened::bearer`];
/// `None` when the read failed or did not reach the last page.
async fn file_locks(portal: &Portal, opened: &Opened<'_>, session: Option<&Session>, path: &str) -> Option<Vec<Lock>> {
    let token = opened.bearer(session).await;
    let (id, branch) = (&opened.listed.id, &opened.branch.name);
    let mut held = Vec::new();
    let mut cursor = String::new();
    for _ in 0..LOCK_PAGES {
        let page = match portal.gateway.locks(token.as_deref(), id, branch, &cursor).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!("the locks could not be read: {error}");
                return None;
            }
        };
        held.extend(page.locks.into_iter().filter(|lock| lock.path == path));
        if !held.is_empty() || page.next.is_empty() {
            return Some(held);
        }
        cursor = page.next;
    }
    tracing::warn!("lorehub.locks held more than {LOCK_PAGES} pages; the lock of {path:?} is unknown");
    None
}

/// The page a Files tab path became: its folder's (with its template), its file's, the redirect to
/// the folder a `/blob/` path names, or the quick start of an empty repository.
enum Built {
    Files(&'static str, pages::FilesPage),
    Text(pages::FileTextPage),
    Asset(pages::FileAssetPage),
    Folder(String),
    Empty(pages::EmptyPage),
}

/// The response of a Files tab path: `built`'s page, or the state page of its error. The page is rendered before
/// any await, so no model is held across one.
async fn answer(portal: &Portal, session: Option<&Session>, built: Result<Built, Opening>) -> Response {
    let opening = match built {
        Ok(Built::Files(template, model)) => return page(portal, template, &model),
        Ok(Built::Text(model)) => return page(portal, "file-text.html", &model),
        Ok(Built::Asset(model)) => return page(portal, "file-asset.html", &model),
        Ok(Built::Folder(href)) => return Redirect::to(&href).into_response(),
        Ok(Built::Empty(model)) => return page(portal, "repo-empty.html", &model),
        Err(opening) => opening,
    };
    refused(portal, session, opening).await
}

#[cfg(test)]
#[path = "browse_anonymous_tests.rs"]
mod anonymous_tests;
#[cfg(test)]
#[path = "browse_branch_tests.rs"]
mod branch_tests;
#[cfg(test)]
#[path = "browse_highlight_tests.rs"]
mod highlight_tests;
#[cfg(test)]
#[path = "browse_lockbox_tests.rs"]
mod lockbox_tests;
#[cfg(test)]
#[path = "browse_raw_tests.rs"]
mod raw_tests;
#[cfg(test)]
#[path = "browse_pages_tests.rs"]
pub(crate) mod tests;
