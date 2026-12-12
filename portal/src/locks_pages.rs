//! The repository locks page `/r/{id}/locks`, behind a signed-in session: one `lore.locks` page over every branch,
//! oldest first, filtered to all, the user's own or the stale locks of that page. A read that fails, other than a
//! repository the user may not read, leaves the page saying the locks are unknown, never that there are none.
//!
//! The my locks page `/locks`: one `lore.myLocks` page of the user's locks across the repositories they read, each
//! with the user's open merge request from its branch, matched by repository and branch name.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::branch_names::names_by_repository;
use crate::browse_pages::{failed, now_ms, open_counting, page, signed_in, COUNT_BUDGET};
use crate::gateway::review::{ListFilter, MergeRequest, MergeRequestPage};
use crate::gateway::{is_mine, Lock, OpError, LOCK_PAGE};
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::pages::{ago, rfc3339_ms, RepoView};
use crate::review_pages::segment;
use crate::session::Session;
use crate::views::{initials, Names, User};
use crate::Portal;

/// The filters, in the order drawn.
const FILTERS: [(&str, &str); 3] = [("all", "All"), ("mine", "Mine"), ("stale", "Stale only")];

/// The most merge requests one `review.list` call answers.
const MERGE_REQUEST_PAGE: u32 = 100;

/// `GET /r/{id}/locks` and `GET /locks`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/locks", get(locks)).route("/locks", get(my_locks))
}

#[derive(Deserialize)]
struct Params {
    filter: Option<String>,
    cursor: Option<String>,
}

/// The filter's key (an unknown or missing one is `all`) and the cursor (empty: the first page).
fn asked(params: Result<Query<Params>, QueryRejection>) -> (&'static str, String) {
    let Ok(Query(params)) = params else {
        return ("all", String::new());
    };
    let filter = FILTERS.iter().map(|(key, _)| *key).find(|key| params.filter.as_deref() == Some(key)).unwrap_or("all");
    (filter, params.cursor.unwrap_or_default())
}

#[derive(Serialize)]
struct FilterTab {
    label: &'static str,
    href: String,
    on: bool,
}

#[derive(Serialize)]
struct Row {
    path: String,
    /// The holder's handle, else the owner id lore sent.
    owner: String,
    initials: String,
    mine: bool,
    branch: String,
    /// "3 d ago"; empty when lore sent no time.
    since: String,
    stale: bool,
}

#[derive(Serialize)]
struct LocksPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    tab: &'static str,
    filter: &'static str,
    filters: Vec<FilterTab>,
    /// The rows the filter keeps of the page read; none when the locks could not be read.
    rows: Option<Vec<Row>>,
    /// The locks of the page read, before the filter.
    read: usize,
    /// The first page, when this is a later one.
    first: Option<String>,
    /// The page after this one, when lore holds more.
    next: Option<String>,
}

/// The locks page at `base` with `filter`, from `cursor` (empty: the first page).
fn href(base: &str, filter: &str, cursor: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("filter", filter);
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
    }
    format!("{base}?{}", query.finish())
}

/// The row of `lock` for the user `user_id` at `now` (Unix milliseconds); an owner lore sent no handle for is
/// named by `names`.
fn row(lock: Lock, user_id: &str, names: &Names, now: u64) -> Row {
    let mine = is_mine(&lock, user_id);
    let owner = if lock.owner_handle.is_empty() { names.of(&lock.owner_id) } else { lock.owner_handle };
    let since = lock.locked_at.as_deref().and_then(rfc3339_ms).map(|at| ago(at, now)).unwrap_or_default();
    Row {
        initials: initials(&owner),
        mine,
        owner,
        path: lock.path,
        branch: lock.branch,
        since,
        stale: lock.stale,
    }
}

async fn locks(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    params: Result<Query<Params>, QueryRejection>,
) -> Response {
    let (filter, cursor) = asked(params);
    let built = async {
        let opened = open_counting(&portal, Some(&session), &id, true).await?;
        let repository = RepositoryId::parse(&id).ok_or(BrowseError::NotFound)?;
        let token = opened.bearer(Some(session.as_ref())).await;
        // An empty branch reads the locks of every branch.
        let listed = match portal.gateway.locks(token.as_deref(), &repository, "", &cursor).await {
            Ok(page) => Some(page),
            Err(OpError::NotFound) => return Err(BrowseError::NotFound),
            Err(error) => {
                tracing::warn!("the locks of repository {} could not be read: {error}", repository.hex());
                None
            }
        };
        // The owners lore sent no handle for: their names are read once for the page.
        let unnamed = listed.iter().flat_map(|page| &page.locks).filter(|lock| lock.owner_handle.is_empty());
        let unnamed = unnamed.map(|lock| lock.owner_id.as_str());
        let names = opened.accounts(&portal, Some(session.as_ref())).await.names(unnamed).await;
        let repo = opened.view(&portal);
        let base = format!("{}/locks", repo.href);
        let filters = FILTERS.iter().map(|(key, label)| FilterTab { label, href: href(&base, key, ""), on: *key == filter }).collect();
        let first = (!cursor.is_empty()).then(|| href(&base, filter, ""));
        let (rows, read, next) = match listed {
            Some(listed) => {
                let read = listed.locks.len();
                let next = (!listed.next.is_empty()).then(|| href(&base, filter, &listed.next));
                let now = now_ms();
                let rows = listed
                    .locks
                    .into_iter()
                    .map(|lock| row(lock, &session.user_id, &names, now))
                    .filter(|row| match filter {
                        "mine" => row.mine,
                        "stale" => row.stale,
                        _ => true,
                    })
                    .collect();
                (Some(rows), read, next)
            }
            None => (None, 0, None),
        };
        Ok::<_, BrowseError>(LocksPage {
            title: format!("{} locks", repo.name),
            user: signed_in(&portal, Some(&session)).await,
            repo,
            tab: "locks",
            filter,
            filters,
            rows,
            read,
            first,
            next,
        })
    }
    .await;
    match built {
        Ok(model) => page(&portal, "repo-locks.html", &model),
        Err(error) => failed(&portal, Some(&session), &error).await,
    }
}

#[derive(Deserialize)]
struct MineParams {
    cursor: Option<String>,
}

#[derive(Serialize)]
struct MergeRequestLink {
    /// The merge request's number, shown as `!number`.
    number: i64,
    title: String,
    href: String,
}

#[derive(Serialize)]
struct MyRow {
    #[serde(flatten)]
    lock: Row,
    /// The repository's name, else its id.
    repository: String,
    repository_href: String,
    /// The user's open merge request, draft or not, from the lock's branch.
    merge_request: Option<MergeRequestLink>,
    /// False when the merge requests or the branch names this row needs could not be read.
    merge_request_known: bool,
}

#[derive(Serialize)]
struct MyLocksPage {
    title: &'static str,
    user: Option<User>,
    nav: &'static str,
    /// The subtitle's "N repositories you can read" ("1000+" past [`crate::lore::LISTING_CAP`]); none when
    /// `lore.list` failed or outlasted [`COUNT_BUDGET`].
    repositories: Option<String>,
    /// None when the locks could not be read.
    rows: Option<Vec<MyRow>>,
    stale: usize,
    /// The stale lock the banner names: the oldest of this page's stale locks, else the first when none has a time.
    stale_lock: Option<StaleLock>,
    first: Option<String>,
    next: Option<String>,
}

#[derive(Serialize)]
struct StaleLock {
    /// The file's name, the last segment of its path.
    name: String,
    /// How long it has been held ("16 d"); empty when lore sent no time.
    held: String,
}

/// The stale lock of `locks` the banner names at `now` (Unix milliseconds): the oldest one with a time, else the first.
fn stale_lock(locks: &[Lock], now: u64) -> Option<StaleLock> {
    let stale = || locks.iter().filter(|lock| lock.stale);
    let timed = stale().filter_map(|lock| lock.locked_at.as_deref().and_then(rfc3339_ms).map(|at| (at, lock))).min_by_key(|(at, _)| *at);
    let (at, lock) = match timed {
        Some((at, lock)) => (Some(at), lock),
        None => (None, stale().next()?),
    };
    let name = lock.path.rsplit('/').next().unwrap_or(&lock.path).to_string();
    let held = at.map(|at| ago(at, now)).map(|ago| ago.strip_suffix(" ago").map_or_else(|| "under a minute".to_string(), str::to_string));
    Some(StaleLock { name, held: held.unwrap_or_default() })
}

/// The user's open merge requests, drafts too, by repository and source branch name, read for the repositories of `locks`.
struct OpenMergeRequests {
    by_branch: HashMap<(String, String), MergeRequest>,
    /// Repositories with a merge request whose source branch name could not be read: its listing failed, or was cut and
    /// the read by id failed.
    unnamed: HashSet<String>,
    /// `review.list` held more than one page of the open ones or of the drafts.
    cut: bool,
}

impl OpenMergeRequests {
    /// `listed`: the page of the open merge requests that are not drafts and the page of the drafts.
    async fn read(portal: &Portal, session: &Session, listed: [MergeRequestPage; 2], locks: &[Lock]) -> OpenMergeRequests {
        let held: HashSet<&str> = locks.iter().map(|lock| lock.repository.as_str()).collect();
        let cut = listed.iter().any(|page| !page.next_cursor.is_empty());
        let items = listed.into_iter().flat_map(|page| page.items);
        let wanted: Vec<MergeRequest> = items.filter(|mr| held.contains(mr.repository.as_str())).collect();
        let names = names_by_repository(portal, session, wanted.iter().map(|mr| (mr.repository.as_str(), mr.source_branch.as_str()))).await;
        let mut open = OpenMergeRequests { by_branch: HashMap::new(), unnamed: HashSet::new(), cut };
        for mr in wanted {
            let Some(branches) = names.get(&mr.repository) else {
                open.unnamed.insert(mr.repository);
                continue;
            };
            match branches.names.get(&mr.source_branch) {
                Some(name) => {
                    open.by_branch.entry((mr.repository.clone(), name.clone())).or_insert(mr);
                }
                // A full listing without the source branch (deleted, say): this merge request matches no lock.
                None if !branches.cut => {}
                None => {
                    open.unnamed.insert(mr.repository);
                }
            }
        }
        open
    }

    /// The merge request from `lock`'s branch; `Err` when it cannot be told.
    fn of(&self, lock: &Lock) -> Result<Option<MergeRequestLink>, ()> {
        if let Some(mr) = self.by_branch.get(&(lock.repository.clone(), lock.branch.clone())) {
            let href = format!("/r/{}/mr/{}", segment(&mr.repository), segment(&mr.id));
            return Ok(Some(MergeRequestLink { number: mr.number, title: mr.title.clone(), href }));
        }
        if self.cut || self.unnamed.contains(&lock.repository) {
            return Err(());
        }
        Ok(None)
    }
}

/// How many repositories the user whose access token is `token` reads, from one `lore.list` read under
/// [`COUNT_BUDGET`]; none when it fails or runs late, never a wrong number.
async fn readable_repositories(portal: &Portal, token: &str) -> Option<String> {
    match tokio::time::timeout(COUNT_BUDGET, portal.gateway.repositories(token)).await {
        Ok(Ok(listing)) => {
            let count = listing.entries.len();
            Some(if listing.cut { format!("{count}+") } else { count.to_string() })
        }
        Ok(Err(error)) => {
            tracing::warn!("the repositories a user reads could not be counted: {error}");
            None
        }
        Err(_) => {
            tracing::warn!("the repositories a user reads were not counted within {COUNT_BUDGET:?}");
            None
        }
    }
}

/// The my locks page from `cursor` (empty: the first page).
fn my_href(cursor: &str) -> String {
    if cursor.is_empty() {
        return "/locks".to_string();
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("cursor", cursor);
    format!("/locks?{}", query.finish())
}

async fn my_locks(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    params: Result<Query<MineParams>, QueryRejection>,
) -> Response {
    let cursor = params.ok().and_then(|Query(params)| params.cursor).unwrap_or_default();
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let open = ListFilter { state: "open", author_id: &session.user_id, ..ListFilter::default() };
    let draft = ListFilter { state: "draft", author_id: &session.user_id, ..ListFilter::default() };
    let listed = async { tokio::try_join!(review.list(&open, "", MERGE_REQUEST_PAGE), review.list(&draft, "", MERGE_REQUEST_PAGE)) };
    let (locks, listed, repositories) =
        tokio::join!(portal.gateway.my_locks(&token, &cursor, LOCK_PAGE), listed, readable_repositories(&portal, &token));
    let first = (!cursor.is_empty()).then(|| my_href(""));
    let locks = match locks {
        Ok(locks) => locks,
        Err(error) => {
            tracing::warn!("the locks of {} could not be read: {error}", session.user_id);
            let model = MyLocksPage { title: "My locks", user: signed_in(&portal, Some(&session)).await, nav: "locks", repositories, rows: None, stale: 0, stale_lock: None, first, next: None };
            return page(&portal, "my-locks.html", &model);
        }
    };
    let open = match listed {
        Ok((open, draft)) => Some(OpenMergeRequests::read(&portal, &session, [open, draft], &locks.locks).await),
        Err(error) => {
            tracing::warn!("the open merge requests of {} could not be read: {error}", session.user_id);
            None
        }
    };
    let now = now_ms();
    let stale_lock = stale_lock(&locks.locks, now);
    let rows: Vec<MyRow> = locks
        .locks
        .into_iter()
        .map(|lock| {
            let found = open.as_ref().map_or(Err(()), |open| open.of(&lock));
            let repository = if lock.repository_name.is_empty() { lock.repository.clone() } else { lock.repository_name.clone() };
            let repository_href = format!("/r/{}", segment(&lock.repository));
            MyRow {
                merge_request_known: found.is_ok(),
                merge_request: found.ok().flatten(),
                repository,
                repository_href,
                // Every lock here is the viewer's own: one lore sent no handle for shows its id prefix, with no names read.
                lock: row(lock, &session.user_id, &Names::default(), now),
            }
        })
        .collect();
    let stale = rows.iter().filter(|row| row.lock.stale).count();
    let next = (!locks.next.is_empty()).then(|| my_href(&locks.next));
    let model = MyLocksPage { title: "My locks", user: signed_in(&portal, Some(&session)).await, nav: "locks", repositories, rows: Some(rows), stale, stale_lock, first, next };
    page(&portal, "my-locks.html", &model)
}

#[cfg(test)]
#[path = "locks_pages_tests.rs"]
mod tests;
