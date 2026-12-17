//! The repository locks page `/r/{id}/locks`, open to a visitor without a session on a public repository (no Mine
//! filter, no release control, no owner ids): one `lorehub.locks` page over every branch,
//! oldest first, filtered to all, the user's own or the stale locks of that page, and to one holder. A read that fails,
//! other than a repository the user may not read, leaves the page saying the locks are unknown, never that there are
//! none. The rows are kept to the locks loreserver's `Query` answers, which also gives the All and Mine counts and
//! the holders; when it fails the page is the `lorehub.locks` page alone.
//!
//! The my locks page `/locks`: one `lorehub.myLocks` page of the user's locks across the repositories they read, each
//! with the user's open merge request from its branch, matched by repository and branch name, kept to the locks
//! `Query` answers in each repository. Both pages release a lock through [`crate::lock_release`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::branch_names::names_by_repository;
use crate::browse_pages::{failed, now_ms, open_counting, page, signed_in, COUNT_BUDGET};
use crate::gateway::review::{ListFilter, MergeRequest, MergeRequestPage};
use crate::gateway::{is_mine, Lock, OpError, LOCK_PAGE, REVIEW_PAGE};
use crate::lock_release::{self, current_of, Current};
use crate::lore::browse::BrowseError;
use crate::lore::locks::holds;
use crate::lore::RepositoryId;
use crate::manage_pages::Banner;
use crate::pages::{ago, rfc3339_ms, RepoView};
use crate::read_budget;
use crate::repository_names::lock_repository;
use crate::review_pages::segment;
use crate::session::Session;
use crate::views::{initials, Names, User};
use crate::Portal;

/// The filters, in the order drawn.
const FILTERS: [(&str, &str); 3] = [("all", "All"), ("mine", "Mine"), ("stale", "Stale only")];

/// `GET /r/{id}/locks`, which a visitor without a session may read.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/locks", get(locks))
}

/// `POST /r/{id}/locks/release`, `POST /r/{id}/locks/lock` and `GET /locks`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/locks/release", post(lock_release::release))
        .route("/r/{id}/locks/lock", post(lock_release::lock))
        .route("/locks", get(my_locks))
}

#[derive(Deserialize)]
struct Params {
    filter: Option<String>,
    cursor: Option<String>,
    holder: Option<String>,
    release: Option<String>,
}

/// What the locks page was asked for.
struct Asked {
    /// The filter's key; an unknown or missing one is `all`.
    filter: &'static str,
    /// Empty: the first page.
    cursor: String,
    /// The holder's name the rows are kept to; empty for every holder.
    holder: String,
    /// Why the release the page came back from did not happen.
    release: Option<String>,
}

fn asked(params: Result<Query<Params>, QueryRejection>) -> Asked {
    let Ok(Query(params)) = params else {
        return Asked {
            filter: "all",
            cursor: String::new(),
            holder: String::new(),
            release: None,
        };
    };
    let filter = FILTERS
        .iter()
        .map(|(key, _)| *key)
        .find(|key| params.filter.as_deref() == Some(key))
        .unwrap_or("all");
    Asked {
        filter,
        cursor: params.cursor.unwrap_or_default(),
        holder: params.holder.unwrap_or_default(),
        release: params.release,
    }
}

#[derive(Serialize)]
struct FilterTab {
    label: &'static str,
    href: String,
    on: bool,
    /// The locks loreserver holds in the repository that the filter keeps; none for Stale only or without `Query`.
    count: Option<usize>,
}

/// The Holder chip: the holder the rows are kept to, or the holders to choose from.
#[derive(Serialize)]
struct HolderChip {
    value: Option<String>,
    /// This page for every holder.
    clear: String,
    /// One per holder `Query` names, by name.
    options: Vec<HolderOption>,
}

#[derive(Serialize)]
struct HolderOption {
    label: String,
    href: String,
}

#[derive(Serialize)]
struct Row {
    path: String,
    /// The holder's handle, else the owner id lorehub sent.
    owner: String,
    initials: String,
    mine: bool,
    branch: String,
    /// "3 d ago"; empty when lorehub sent no time.
    since: String,
    stale: bool,
    /// The row carries a Release form.
    release: bool,
}

#[derive(Serialize)]
struct LocksPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    tab: &'static str,
    filter: &'static str,
    filters: Vec<FilterTab>,
    holder: Option<HolderChip>,
    /// A filter or a holder keeps the rows to part of the page.
    narrowed: bool,
    /// The rows the filter keeps of the page read; none when the locks could not be read.
    rows: Option<Vec<Row>>,
    /// The locks of the page read, before the filter.
    read: usize,
    /// This page, where a Release form comes back to.
    back: String,
    banner: Option<Banner>,
    /// The first page, when this is a later one.
    first: Option<String>,
    /// The page after this one, when lorehub holds more.
    next: Option<String>,
}

/// The locks page at `base` with `filter` and `holder` (empty: every holder), from `cursor` (empty: the first page).
fn href(base: &str, filter: &str, holder: &str, cursor: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("filter", filter);
    if !holder.is_empty() {
        query.append_pair("holder", holder);
    }
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
    }
    format!("{base}?{}", query.finish())
}

/// The row of `lock` for the viewer `user_id` (none: a visitor, who holds no lock) at `now` (Unix milliseconds); an
/// owner lorehub sent no handle for is named by `names`.
fn row(lock: Lock, user_id: Option<&str>, names: &Names, now: u64) -> Row {
    let mine = user_id.is_some_and(|user_id| is_mine(&lock, user_id));
    let owner = if lock.owner_handle.is_empty() {
        names.of(&lock.owner_id)
    } else {
        lock.owner_handle
    };
    let since = lock
        .locked_at
        .as_deref()
        .and_then(rfc3339_ms)
        .map(|at| ago(at, now))
        .unwrap_or_default();
    Row {
        initials: initials(&owner),
        mine,
        owner,
        path: lock.path,
        branch: lock.branch,
        since,
        stale: lock.stale,
        release: false,
    }
}

async fn locks(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
    params: Result<Query<Params>, QueryRejection>,
) -> Response {
    let session = session.as_deref();
    let Asked {
        filter,
        cursor,
        holder,
        release,
    } = asked(params);
    let filter = if session.is_none() && filter == "mine" {
        "all"
    } else {
        filter
    };
    let built = async {
        let opened = open_counting(&portal, session, &id, true).await?;
        let repository = RepositoryId::parse(&id).ok_or(BrowseError::NotFound)?;
        let token = opened.bearer(session).await;
        let ids = opened
            .branches
            .entries
            .iter()
            .map(|branch| (branch.name.clone(), branch.id.clone()))
            .collect();
        // An empty branch reads the locks of every branch.
        let (listed, current) = tokio::join!(
            portal.gateway.locks(token.as_deref(), &repository, "", &cursor),
            Current::read(opened.repo.query_repo(), ids)
        );
        let listed = match listed {
            Ok(page) => Some(page),
            Err(OpError::NotFound) => return Err(BrowseError::NotFound),
            Err(error) => {
                read_budget::failed(&format!("the locks of repository {}", repository.hex()), &error);
                None
            }
        };
        // A lock loreserver no longer holds (released since the bridge last reconciled) is left out.
        let listed = listed.map(|mut page| {
            page.locks
                .retain(|lock| current.as_ref().is_none_or(|current| current.holds(lock)));
            page
        });
        // The holders' handles lorehub sent; the other owners' names are read once for the page.
        let mut handles: HashMap<String, String> = HashMap::new();
        for lock in listed
            .iter()
            .flat_map(|page| &page.locks)
            .filter(|lock| !lock.owner_handle.is_empty())
        {
            handles.insert(lock.owner_id.to_ascii_lowercase(), lock.owner_handle.clone());
        }
        let unnamed = listed
            .iter()
            .flat_map(|page| &page.locks)
            .filter(|lock| lock.owner_handle.is_empty())
            .map(|lock| lock.owner_id.as_str());
        let holders = current
            .iter()
            .flat_map(|current| &current.locks)
            .map(|held| held.owner.as_str());
        let unnamed: Vec<&str> = unnamed
            .chain(holders.filter(|owner| !handles.contains_key(&owner.to_ascii_lowercase())))
            .collect();
        let names = opened.accounts(&portal, session).await.names(unnamed).await;
        let mut repo = opened.view(&portal);
        if let Some(current) = &current {
            repo.locks = Some(u32::try_from(current.locks.len()).unwrap_or(u32::MAX));
        }
        let base = format!("{}/locks", repo.href);
        let counts = current.as_ref().map(|current| {
            let mine = session.map(|session| {
                current
                    .locks
                    .iter()
                    .filter(|held| holds(held, &session.user_id))
                    .count()
            });
            (current.locks.len(), mine)
        });
        let filters = FILTERS
            .iter()
            .filter(|(key, _)| session.is_some() || *key != "mine")
            .map(|(key, label)| FilterTab {
                label,
                href: href(&base, key, &holder, ""),
                on: *key == filter,
                count: counts.and_then(|(all, mine)| match *key {
                    "all" => Some(all),
                    "mine" => mine,
                    _ => None,
                }),
            })
            .collect();
        let holder_chip = holder_chip(&base, filter, &holder, current.as_ref(), |owner| {
            handles
                .get(&owner.to_ascii_lowercase())
                .cloned()
                .unwrap_or_else(|| names.of(owner))
        });
        let first = (!cursor.is_empty()).then(|| href(&base, filter, &holder, ""));
        let writes = opened.writes();
        let manages = opened.manages();
        let (rows, read, next) = match listed {
            Some(listed) => {
                let read = listed.locks.len();
                let next = (!listed.next.is_empty()).then(|| href(&base, filter, &holder, &listed.next));
                let now = now_ms();
                let rows = listed
                    .locks
                    .into_iter()
                    .map(|lock| {
                        let mut row = row(lock, session.map(|session| session.user_id.as_str()), &names, now);
                        row.release = writes && !row.branch.is_empty() && (row.mine || manages);
                        row
                    })
                    .filter(|row| match filter {
                        "mine" => row.mine,
                        "stale" => row.stale,
                        _ => true,
                    })
                    .filter(|row| holder.is_empty() || row.owner == holder)
                    .collect();
                (Some(rows), read, next)
            }
            None => (None, 0, None),
        };
        Ok::<_, BrowseError>(LocksPage {
            title: format!("{} locks", repo.name),
            user: signed_in(&portal, session).await,
            back: href(&base, filter, &holder, &cursor),
            repo,
            tab: "locks",
            filter,
            filters,
            narrowed: filter != "all" || !holder.is_empty(),
            holder: holder_chip,
            rows,
            read,
            first,
            next,
            banner: lock_release::banner(release.as_deref()),
        })
    }
    .await;
    match built {
        Ok(model) => page(&portal, "repo-locks.html", &model),
        Err(error) => failed(&portal, session, &error).await,
    }
}

/// The Holder chip of the page at `base` with `filter`: the chosen `holder` with its clear link, else the holders
/// `current` names (by `name_of` their owner id) to choose from; none with neither.
fn holder_chip(
    base: &str,
    filter: &str,
    holder: &str,
    current: Option<&Current>,
    name_of: impl Fn(&str) -> String,
) -> Option<HolderChip> {
    let clear = href(base, filter, "", "");
    if !holder.is_empty() {
        return Some(HolderChip {
            value: Some(holder.to_string()),
            clear,
            options: Vec::new(),
        });
    }
    // An owner with no name read has no option: "unknown user" names no holder a filter could match.
    let mut names: Vec<String> = current?
        .locks
        .iter()
        .map(|held| name_of(&held.owner))
        .filter(|name| name != crate::views::UNKNOWN_USER)
        .collect();
    names.sort_unstable();
    names.dedup();
    let options = names
        .into_iter()
        .map(|name| HolderOption {
            href: href(base, filter, &name, ""),
            label: name,
        })
        .collect();
    Some(HolderChip {
        value: None,
        clear,
        options,
    })
}

#[derive(Deserialize)]
struct MineParams {
    cursor: Option<String>,
    release: Option<String>,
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
    /// The repository's name, else "unknown repository".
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
    /// `lorehub.list` failed or outlasted [`COUNT_BUDGET`].
    repositories: Option<String>,
    /// None when the locks could not be read.
    rows: Option<Vec<MyRow>>,
    stale: usize,
    /// The stale lock the banner names: the oldest of this page's stale locks, else the first when none has a time.
    stale_lock: Option<StaleLock>,
    first: Option<String>,
    next: Option<String>,
    /// This page, where a Release form comes back to.
    back: String,
    banner: Option<Banner>,
}

#[derive(Serialize)]
struct StaleLock {
    /// The file's name, the last segment of its path.
    name: String,
    /// How long it has been held ("16 d"); empty when lorehub sent no time.
    held: String,
}

/// The stale lock of `locks` the banner names at `now` (Unix milliseconds): the oldest one with a time, else the first.
fn stale_lock(locks: &[Lock], now: u64) -> Option<StaleLock> {
    let stale = || locks.iter().filter(|lock| lock.stale);
    let timed = stale()
        .filter_map(|lock| lock.locked_at.as_deref().and_then(rfc3339_ms).map(|at| (at, lock)))
        .min_by_key(|(at, _)| *at);
    let (at, lock) = match timed {
        Some((at, lock)) => (Some(at), lock),
        None => (None, stale().next()?),
    };
    let name = lock.path.rsplit('/').next().unwrap_or(&lock.path).to_string();
    let held = at.map(|at| ago(at, now)).map(|ago| {
        ago.strip_suffix(" ago")
            .map_or_else(|| "under a minute".to_string(), str::to_string)
    });
    Some(StaleLock {
        name,
        held: held.unwrap_or_default(),
    })
}

/// The user's open merge requests, drafts too, by repository and source branch name, read for the repositories of `locks`.
struct OpenMergeRequests {
    by_branch: HashMap<(String, String), MergeRequest>,
    /// Repositories with a merge request whose source branch name could not be read: its listing failed or found no
    /// repository, or was cut and the read by id failed.
    unnamed: HashSet<String>,
    /// `review.list` held more than one page of the open ones or of the drafts.
    cut: bool,
}

impl OpenMergeRequests {
    /// `listed`: the page of the open merge requests that are not drafts and the page of the drafts.
    async fn read(
        portal: &Portal,
        session: &Session,
        listed: [MergeRequestPage; 2],
        locks: &[Lock],
    ) -> OpenMergeRequests {
        let held: HashSet<&str> = locks.iter().map(|lock| lock.repository.as_str()).collect();
        let cut = listed.iter().any(|page| !page.next_cursor.is_empty());
        let items = listed.into_iter().flat_map(|page| page.items);
        let wanted: Vec<MergeRequest> = items.filter(|mr| held.contains(mr.repository.as_str())).collect();
        let names = names_by_repository(
            portal,
            session,
            wanted
                .iter()
                .map(|mr| (mr.repository.as_str(), mr.source_branch.as_str())),
        )
        .await;
        let mut open = OpenMergeRequests {
            by_branch: HashMap::new(),
            unnamed: HashSet::new(),
            cut,
        };
        for mr in wanted {
            let Some(branches) = names.get(&mr.repository) else {
                open.unnamed.insert(mr.repository);
                continue;
            };
            match branches.names.get(&mr.source_branch) {
                Some(name) => {
                    open.by_branch
                        .entry((mr.repository.clone(), name.clone()))
                        .or_insert(mr);
                }
                // A full listing without the source branch (deleted, say), or a cut one whose read by id found no such
                // branch: this merge request matches no lock.
                None if !branches.cut || branches.absent.contains(&mr.source_branch) => {}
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
            return Ok(Some(MergeRequestLink {
                number: mr.number,
                title: mr.title.clone(),
                href,
            }));
        }
        if self.cut || self.unnamed.contains(&lock.repository) {
            return Err(());
        }
        Ok(None)
    }
}

/// How many repositories the user whose access token is `token` reads, from one `lorehub.list` read under
/// [`COUNT_BUDGET`]; none when it fails or runs late, never a wrong number, and the page is marked partial.
async fn readable_repositories(portal: &Portal, token: &str) -> Option<String> {
    let listing = read_budget::within(
        COUNT_BUDGET,
        "the repositories a user reads",
        portal.gateway.repositories(token),
    )
    .await?;
    let count = listing.entries.len();
    Some(if listing.cut {
        format!("{count}+")
    } else {
        count.to_string()
    })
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
    let (cursor, release) = params
        .ok()
        .map(|Query(params)| (params.cursor.unwrap_or_default(), params.release))
        .unwrap_or_default();
    let back = my_href(&cursor);
    let banner = lock_release::banner(release.as_deref());
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let open = ListFilter {
        state: "open",
        author_id: &session.user_id,
        ..ListFilter::default()
    };
    let draft = ListFilter {
        state: "draft",
        author_id: &session.user_id,
        ..ListFilter::default()
    };
    let listed = async {
        tokio::try_join!(
            review.list(&open, "", REVIEW_PAGE),
            review.list(&draft, "", REVIEW_PAGE)
        )
    };
    let (locks, listed, repositories) = tokio::join!(
        portal.gateway.my_locks(&token, &cursor, LOCK_PAGE),
        listed,
        readable_repositories(&portal, &token)
    );
    let first = (!cursor.is_empty()).then(|| my_href(""));
    let mut locks = match locks {
        Ok(locks) => locks,
        Err(error) => {
            read_budget::failed(&format!("the locks of {}", session.user_id), &error);
            let model = MyLocksPage {
                title: "My locks",
                user: signed_in(&portal, Some(&session)).await,
                nav: "locks",
                repositories,
                rows: None,
                stale: 0,
                stale_lock: None,
                first,
                next: None,
                back,
                banner,
            };
            return page(&portal, "my-locks.html", &model);
        }
    };
    let open = async {
        match listed {
            Ok((open, draft)) => Some(OpenMergeRequests::read(&portal, &session, [open, draft], &locks.locks).await),
            Err(error) => {
                read_budget::failed(&format!("the open merge requests of {}", session.user_id), &error);
                None
            }
        }
    };
    let (open, current) = tokio::join!(open, current_of(&portal, &session, &locks.locks));
    // A lock loreserver no longer holds (released since the bridge last reconciled) is left out.
    locks
        .locks
        .retain(|lock| current.get(&lock.repository).is_none_or(|current| current.holds(lock)));
    let now = now_ms();
    let stale_lock = stale_lock(&locks.locks, now);
    let rows: Vec<MyRow> = locks
        .locks
        .into_iter()
        .map(|lock| {
            let found = open.as_ref().map_or(Err(()), |open| open.of(&lock));
            let repository = lock_repository(&lock);
            let repository_href = format!("/r/{}", segment(&lock.repository));
            MyRow {
                merge_request_known: found.is_ok(),
                merge_request: found.ok().flatten(),
                repository,
                repository_href,
                // Every lock here is the viewer's own: one lorehub sent no handle for shows as "unknown user", with no names read.
                lock: Row {
                    release: !lock.branch.is_empty(),
                    ..row(lock, Some(&session.user_id), &Names::default(), now)
                },
            }
        })
        .collect();
    let stale = rows.iter().filter(|row| row.lock.stale).count();
    let next = (!locks.next.is_empty()).then(|| my_href(&locks.next));
    let model = MyLocksPage {
        title: "My locks",
        user: signed_in(&portal, Some(&session)).await,
        nav: "locks",
        repositories,
        rows: Some(rows),
        stale,
        stale_lock,
        first,
        next,
        back,
        banner,
    };
    page(&portal, "my-locks.html", &model)
}

#[cfg(test)]
#[path = "locks_pages_tests.rs"]
mod tests;
