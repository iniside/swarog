//! The merge request lists, behind a signed-in session: `/merge-requests` over every repository the user reads,
//! filtered to the merge requests they are asked to review, their own or all, and `/r/{id}/merge-requests` in one
//! repository. Each is a `review.list` page of one state tab with the counts of every tab; a failed list becomes the
//! D6 page. The cross-repository list's New merge request opens `/merge-requests/new`, a pick of the repositories
//! `lore.list` names with `write` (review.create needs it), each linking its new merge request form.

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::branch_names::{ends_of, name_in, name_past_the_cut, names, names_by_repository};
use crate::browse_pages::{failed, now_ms, open_counting, page, signed_in};
use crate::gateway::review::{ListFilter, MergeRequest, MergeRequestPage, Review, StateCounts};
use crate::lore::browse::BrowseError;
use crate::lore::{RepositoryId, LISTING_CAP};
use crate::pages::{ago, encode_path, rfc3339_ms, RepoView};
use crate::repository_names::{name_of, readable, UNKNOWN_REPOSITORY};
use crate::session::Session;
use crate::views::{initials, User};
use crate::Portal;

/// Merge requests on one list page.
const PAGE: u32 = 50;
/// Rows of the Recently merged panel.
const RECENT: u32 = 5;
/// The state tabs, in the order drawn.
const TABS: [(&str, &str); 4] = [("open", "Open"), ("draft", "Drafts"), ("merged", "Merged"), ("closed", "Closed")];

/// `GET /merge-requests`, `GET /merge-requests/new` and `GET /r/{id}/merge-requests`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/merge-requests", get(across))
        .route("/merge-requests/new", get(pick))
        .route("/r/{id}/merge-requests", get(in_repository))
}

/// A repository the user may open a merge request in.
#[derive(Serialize)]
struct Pick {
    name: String,
    description: String,
    href: String,
}

#[derive(Serialize)]
struct PickPage {
    title: &'static str,
    user: Option<User>,
    rows: Vec<Pick>,
    /// The listing stopped at [`LISTING_CAP`] repositories: a repository past it is not offered.
    cut: bool,
    cap: usize,
}

/// The repositories of the user's `lore.list` they hold `write` on, each linking its new merge request form; a
/// failed listing is the D6 page.
async fn pick(State(portal): State<Arc<Portal>>, Extension(session): Extension<Arc<Session>>) -> Response {
    let token = session.login.lock().await.access_token.clone();
    let listing = match portal.gateway.repositories(&token).await {
        Ok(listing) => listing,
        Err(error) => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
    };
    let rows = listing
        .entries
        .iter()
        .filter(|repository| repository.writes())
        .map(|repository| Pick {
            name: if repository.name.is_empty() { UNKNOWN_REPOSITORY.to_string() } else { repository.name.clone() },
            description: repository.description.clone(),
            href: format!("/r/{}/mr/new", repository.id.hex()),
        })
        .collect();
    let model = PickPage { title: "New merge request", user: signed_in(&portal, Some(&session)).await, rows, cut: listing.cut, cap: LISTING_CAP };
    page(&portal, "merge-request-pick.html", &model)
}

#[derive(Deserialize)]
struct ListParams {
    tab: Option<String>,
    who: Option<String>,
    cursor: Option<String>,
}

/// Whose merge requests the cross-repository list keeps.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Who {
    Review,
    Mine,
    All,
}

impl Who {
    const EVERY: [Who; 3] = [Who::Review, Who::Mine, Who::All];

    fn key(self) -> &'static str {
        match self {
            Who::Review => "review",
            Who::Mine => "mine",
            Who::All => "all",
        }
    }

    /// The filter of `state` this keeps for the user `user_id`.
    fn filter<'a>(self, user_id: &'a str, state: &'a str) -> ListFilter<'a> {
        match self {
            Who::Review => ListFilter { state, reviewer_id: user_id, ..ListFilter::default() },
            Who::Mine => ListFilter { state, author_id: user_id, ..ListFilter::default() },
            Who::All => ListFilter { state, ..ListFilter::default() },
        }
    }
}

/// What the query asks for.
struct Asked {
    tab: &'static str,
    who: Who,
    cursor: String,
}

/// A query that does not parse, or names an unknown tab or filter, asks for the default (open, review requested):
/// the list page always renders.
fn asked(params: Result<Query<ListParams>, QueryRejection>) -> Asked {
    let ListParams { tab, who, cursor } = match params {
        Ok(Query(params)) => params,
        Err(_) => ListParams { tab: None, who: None, cursor: None },
    };
    let tab = TABS.into_iter().map(|(key, _)| key).find(|key| tab.as_deref() == Some(*key)).unwrap_or("open");
    let who = Who::EVERY.into_iter().find(|w| who.as_deref() == Some(w.key())).unwrap_or(Who::Review);
    Asked { tab, who, cursor: cursor.unwrap_or_default() }
}

/// One state tab or filter button.
#[derive(Serialize)]
struct Link {
    label: String,
    count: Option<i64>,
    href: String,
    on: bool,
}

#[derive(Serialize)]
pub(crate) struct Row {
    title: String,
    href: String,
    /// The merge request's number, shown as `!number`.
    number: i64,
    draft: bool,
    labels: Vec<String>,
    /// The repository's name, or "unknown repository" when the one `lore.list` page did not hold it; none on a repository's
    /// own list.
    repository: Option<String>,
    source: String,
    target: String,
    /// Empty once the author's account is deleted.
    author: String,
    initials: String,
    comments: i64,
    updated: String,
    merged_by: String,
    merged_by_initials: String,
    revision: String,
    revision_href: String,
    merged: String,
}

#[derive(Serialize)]
struct Lists {
    tabs: Vec<Link>,
    /// The Review requested, Mine and All buttons of the cross-repository list.
    who: Vec<Link>,
    rows: Vec<Row>,
    state: &'static str,
    total: i64,
    /// The repository the foot names, on a repository's own list.
    place: Option<String>,
    newer: Option<String>,
    older: Option<String>,
    /// The Recently merged panel: on the Open tab, when its read answered.
    merged: Option<Vec<Row>>,
}

#[derive(Serialize)]
struct AcrossPage {
    title: &'static str,
    user: Option<User>,
    /// The sidebar entry drawn active: the filter's key.
    nav: &'static str,
    /// "6 repositories" of the one `lore.list` page read; none when it failed.
    readable: Option<String>,
    lists: Lists,
}

#[derive(Serialize)]
struct RepoPage {
    title: String,
    user: Option<User>,
    repo: RepoView,
    tab: &'static str,
    lists: Lists,
}

/// `text` as one URL path segment.
pub(crate) fn segment(text: &str) -> String {
    encode_path(text).replace('/', "%2F")
}

/// The list at `base` on state `tab`, with filter `who` when given, from `cursor` (empty: the first page).
fn list_href(base: &str, tab: &str, who: Option<Who>, cursor: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("tab", tab);
    if let Some(who) = who {
        query.append_pair("who", who.key());
    }
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
    }
    format!("{base}?{}", query.finish())
}

fn of(counts: &StateCounts, state: &str) -> i64 {
    match state {
        "draft" => counts.draft,
        "merged" => counts.merged,
        "closed" => counts.closed,
        _ => counts.open,
    }
}

/// How long ago the RFC3339 `text` was; "—" for none.
fn when(text: &str, now: u64) -> String {
    rfc3339_ms(text).map_or_else(|| "—".to_string(), |ms| ago(ms, now))
}

/// The list row of `mr` at `now`, in `repository` (none on a repository's own list), its branches named by `branch`.
pub(crate) fn row(mr: &MergeRequest, repository: Option<String>, branch: &dyn Fn(&str, &str) -> String, now: u64) -> Row {
    let at = format!("/r/{}", segment(&mr.repository));
    Row {
        title: mr.title.clone(),
        href: format!("{at}/mr/{}", segment(&mr.id)),
        number: mr.number,
        draft: mr.draft,
        labels: mr.labels.clone(),
        repository,
        source: branch(&mr.repository, &mr.source_branch),
        target: branch(&mr.repository, &mr.target_branch),
        author: mr.author_handle.clone(),
        initials: initials(&mr.author_handle),
        comments: mr.comment_count,
        updated: when(&mr.updated_at, now),
        merged_by: mr.merged_by_handle.clone(),
        merged_by_initials: initials(&mr.merged_by_handle),
        revision: mr.source_head.clone(),
        revision_href: format!("{at}/rev/{}", segment(&mr.source_head)),
        merged: when(&mr.merged_at, now),
    }
}

/// What one list page read.
struct Input<'a> {
    asked: &'a Asked,
    /// The page's own path.
    base: &'a str,
    /// The cross-repository list's filter buttons, each with the counts of its filter (the asked one's from
    /// `listed`; none when its read failed); empty on a repository's own list.
    who: Vec<(Who, Option<StateCounts>)>,
    listed: MergeRequestPage,
    merged: Option<Vec<MergeRequest>>,
    place: Option<String>,
    /// A cross row's repository name, none on a repository's own list.
    name: &'a dyn Fn(&str) -> Option<String>,
    /// A row's branch name by its repository and branch id.
    branch: &'a dyn Fn(&str, &str) -> String,
    now: u64,
}

/// The noun of `tab` for a count of several: "drafts" for the drafts tab, the state itself for the others.
fn plural(tab: &str) -> &str {
    if tab == "draft" { "drafts" } else { tab }
}

fn lists(input: Input<'_>) -> Lists {
    let Input { asked, base, who, listed, merged, place, name, branch, now } = input;
    let filter = (!who.is_empty()).then_some(asked.who);
    let tabs = TABS
        .into_iter()
        .map(|(key, label)| Link {
            label: label.to_string(),
            count: Some(of(&listed.counts, key)),
            href: list_href(base, key, filter, ""),
            on: key == asked.tab,
        })
        .collect();
    let who = who
        .into_iter()
        .map(|(w, counts)| Link {
            label: match w {
                Who::Review => "Review requested".to_string(),
                Who::Mine => "Mine".to_string(),
                Who::All => format!("All {}", plural(asked.tab)),
            },
            count: counts.map(|counts| of(&counts, asked.tab)),
            href: list_href(base, asked.tab, Some(w), ""),
            on: w == asked.who,
        })
        .collect();
    let rows = listed.items.iter().map(|mr| row(mr, name(&mr.repository), branch, now)).collect();
    Lists {
        tabs,
        who,
        rows,
        state: asked.tab,
        total: of(&listed.counts, asked.tab),
        place,
        newer: (!asked.cursor.is_empty()).then(|| list_href(base, asked.tab, filter, "")),
        older: (!listed.next_cursor.is_empty()).then(|| list_href(base, asked.tab, filter, &listed.next_cursor)),
        merged: merged.map(|items| items.iter().map(|mr| row(mr, name(&mr.repository), branch, now)).collect()),
    }
}

/// The counts `filter` keeps (`review.list`, one row read); none when the read fails.
async fn counts(review: &Review<'_>, filter: ListFilter<'_>) -> Option<StateCounts> {
    match review.list(&filter, "", 1).await {
        Ok(page) => Some(page.counts),
        Err(error) => {
            tracing::warn!("a merge request filter could not be counted: {error}");
            None
        }
    }
}

/// The Recently merged panel's rows `filter` keeps, read on the Open tab only; none when the read fails.
async fn recent(review: &Review<'_>, tab: &str, filter: ListFilter<'_>) -> Option<Vec<MergeRequest>> {
    if tab != "open" {
        return None;
    }
    match review.list(&filter, "", RECENT).await {
        Ok(page) => Some(page.items),
        Err(error) => {
            tracing::warn!("the recently merged merge requests could not be read: {error}");
            None
        }
    }
}

async fn across(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
    let asked = asked(params);
    let token = session.login.lock().await.access_token.clone();
    let review = portal.gateway.review(&token);
    let me = session.user_id.as_str();
    let filter = asked.who.filter(me, asked.tab);
    let listed = review.list(&filter, &asked.cursor, PAGE);
    let others = futures::future::join_all(
        Who::EVERY.into_iter().filter(|w| *w != asked.who).map(|w| {
            let review = &review;
            let tab = asked.tab;
            async move { (w, counts(review, w.filter(me, tab)).await) }
        }),
    );
    let merged = recent(&review, asked.tab, asked.who.filter(me, "merged"));
    let (listed, others, merged, names) = tokio::join!(listed, others, merged, portal.gateway.repository_names(&token));
    let listed = match listed {
        Ok(listed) => listed,
        Err(error) => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
    };
    let (names, readable) = readable(names, "the merge request list");
    let name = |id: &str| Some(name_of(&names, id));
    let shown = ends_of(listed.items.iter().chain(merged.iter().flatten()));
    let branches = names_by_repository(&portal, &session, shown).await;
    let branch = |repository: &str, id: &str| name_in(branches.get(repository).map(|named| &named.names), id);
    let who = Who::EVERY
        .into_iter()
        .map(|w| match others.iter().find(|(other, _)| *other == w) {
            Some((_, counts)) => (w, *counts),
            None => (w, Some(listed.counts)),
        })
        .collect();
    let lists = lists(Input { asked: &asked, base: "/merge-requests", who, listed, merged, place: None, name: &name, branch: &branch, now: now_ms() });
    let model = AcrossPage { title: "Merge requests", user: signed_in(&portal, Some(&session)).await, nav: asked.who.key(), readable, lists };
    page(&portal, "merge-requests.html", &model)
}

async fn in_repository(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
    let asked = asked(params);
    let built = async {
        // The page's own list counts the open merge requests, drafts included, the tab shows.
        let opened = open_counting(&portal, Some(&session), &id, false).await?;
        let hex = RepositoryId::parse(&id).ok_or(BrowseError::NotFound)?.hex();
        let token = session.login.lock().await.access_token.clone();
        let review = portal.gateway.review(&token);
        let filter = ListFilter { repository: &hex, state: asked.tab, ..ListFilter::default() };
        let merged = ListFilter { repository: &hex, state: "merged", ..ListFilter::default() };
        let (listed, merged) = tokio::join!(review.list(&filter, &asked.cursor, PAGE), recent(&review, asked.tab, merged));
        let listed = listed?;
        let mut branches = names(opened.branches.entries.iter().chain([&opened.default_branch]));
        if opened.branches.cut {
            let shown = ends_of(listed.items.iter().chain(merged.iter().flatten())).into_iter().map(|(_, id)| id);
            name_past_the_cut(&opened.repo, &mut branches, shown).await;
        }
        let mut repo = opened.view(&portal);
        repo.merge_requests = Some(listed.counts.open + listed.counts.draft);
        let base = format!("{}/merge-requests", repo.href);
        let lists = lists(Input {
            asked: &asked,
            base: &base,
            who: Vec::new(),
            listed,
            merged,
            place: Some(repo.name.clone()),
            name: &|_| None,
            branch: &|_, id| name_in(Some(&branches), id),
            now: now_ms(),
        });
        Ok::<_, BrowseError>(RepoPage {
            title: format!("{} merge requests", repo.name),
            user: signed_in(&portal, Some(&session)).await,
            repo,
            tab: "merge-requests",
            lists,
        })
    }
    .await;
    match built {
        Ok(model) => page(&portal, "repo-merge-requests.html", &model),
        Err(error) => failed(&portal, Some(&session), &error).await,
    }
}

#[cfg(test)]
#[path = "review_pages_tests.rs"]
mod tests;
