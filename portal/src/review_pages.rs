//! The merge request lists, behind a signed-in session: `/merge-requests` over every repository the user reads,
//! filtered to the merge requests they are asked to review, their own or all, and `/r/{id}/merge-requests` in one
//! repository. Each is a `review.list` page of one state tab with the counts of every tab; a failed list becomes the
//! D6 page; `/r/{id}/merge-requests` alone also answers a visitor without a session, as `review.publicList` (no
//! Author or Reviewer filter, no user ids). The cross-repository list's New merge request opens `/merge-requests/new`, a pick of the repositories
//! `lorehub.list` names with `write` (review.create needs it), each linking its new merge request form.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::branch_names::{ends_of, name_in, name_past_the_cut, names, names_by_repository, UNKNOWN_BRANCH};
use crate::browse_pages::{budgeted_counts, failed, now_ms, open_counting, page, signed_in};
use crate::cursor_trail::{trail_of, trail_text};
use crate::gateway::review::{
    ListFilter, ListReviewState, MergeRequest, MergeRequestPage, Review, StateCounts, MAX_ID_BYTES,
};
use crate::lore::browse::BrowseError;
use crate::lore::{RepositoryId, LISTING_CAP};
use crate::merge_request_pages::reviewer_row;
use crate::pages::{ago, encode_path, rfc3339_ms, RepoView};
use crate::repository_names::{name_of, readable, shown};
use crate::session::Session;
use crate::views::{initials, User};
use crate::Portal;

/// Merge requests on one list page.
const PAGE: u32 = 50;
/// Rows of the Recently merged panel.
const RECENT: u32 = 5;
/// The state tabs, in the order drawn.
const TABS: [(&str, &str); 4] = [
    ("open", "Open"),
    ("draft", "Drafts"),
    ("merged", "Merged"),
    ("closed", "Closed"),
];

/// `GET /merge-requests` and `GET /merge-requests/new`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/merge-requests", get(across))
        .route("/merge-requests/new", get(pick))
}

/// `GET /r/{id}/merge-requests`, which a visitor without a session may read.
pub(crate) fn public_routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/merge-requests", get(in_repository))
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

/// The repositories of the user's `lorehub.list` they hold `write` on, each linking its new merge request form; a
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
            name: shown(&repository.name),
            description: repository.description.clone().unwrap_or_default(),
            href: format!("/r/{}/mr/new", repository.id.hex()),
        })
        .collect();
    let model = PickPage {
        title: "New merge request",
        user: signed_in(&portal, Some(&session)).await,
        rows,
        cut: listing.cut,
        cap: LISTING_CAP,
    };
    page(&portal, "merge-request-pick.html", &model)
}

#[derive(Default, Deserialize)]
struct ListParams {
    tab: Option<String>,
    who: Option<String>,
    cursor: Option<String>,
    /// The cursors of the pages before this one, oldest first, the first page's left out ([`trail_of`]).
    trail: Option<String>,
    /// The Repository filter: a repository id (the cross-repository list only).
    repo: Option<String>,
    /// The Author and Reviewer filters: user ids.
    author: Option<String>,
    reviewer: Option<String>,
}

/// The Repository, Author and Reviewer filters asked for; each empty one keeps every merge request.
#[derive(Clone, Default)]
struct Picked {
    /// A repository id, as hex.
    repository: String,
    author: String,
    reviewer: String,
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

    /// The filter of `state` this keeps for the user `user_id`, narrowed by `picked`: Mine keeps the user as the
    /// author and Review requested as the reviewer over the picked one.
    fn filter<'a>(self, user_id: &'a str, state: &'a str, picked: &'a Picked) -> ListFilter<'a> {
        let base = ListFilter {
            repository: &picked.repository,
            state,
            author_id: &picked.author,
            reviewer_id: &picked.reviewer,
            with_review_state: false,
        };
        match self {
            Who::Review => ListFilter {
                reviewer_id: user_id,
                ..base
            },
            Who::Mine => ListFilter {
                author_id: user_id,
                ..base
            },
            Who::All => base,
        }
    }
}

/// What the query asks for.
struct Asked {
    tab: &'static str,
    who: Who,
    cursor: String,
    /// The cursors of the pages before this one ([`ListParams::trail`]); empty on the first two pages.
    trail: Vec<String>,
    picked: Picked,
}

/// A query that does not parse, or names an unknown tab or filter, asks for the default (open, review requested):
/// the list page always renders.
fn asked(params: Result<Query<ListParams>, QueryRejection>) -> Asked {
    let ListParams {
        tab,
        who,
        cursor,
        trail,
        repo,
        author,
        reviewer,
    } = match params {
        Ok(Query(params)) => params,
        Err(_) => ListParams::default(),
    };
    let tab = TABS
        .into_iter()
        .map(|(key, _)| key)
        .find(|key| tab.as_deref() == Some(*key))
        .unwrap_or("open");
    let who = Who::EVERY
        .into_iter()
        .find(|w| who.as_deref() == Some(w.key()))
        .unwrap_or(Who::Review);
    let cursor = cursor.unwrap_or_default();
    // A trail without a cursor names no page: the first page has none.
    let trail = if cursor.is_empty() {
        Vec::new()
    } else {
        trail_of(&trail.unwrap_or_default())
    };
    // An id review.list refuses (over its cap, or holding NUL) filters nothing, so the list still renders.
    let user = |id: Option<String>| {
        id.map(|id| id.trim().to_string())
            .filter(|id| id.len() <= MAX_ID_BYTES && !id.contains('\0'))
            .unwrap_or_default()
    };
    let repository = repo
        .as_deref()
        .and_then(RepositoryId::parse)
        .map(|id| id.hex())
        .unwrap_or_default();
    Asked {
        tab,
        who,
        cursor,
        trail,
        picked: Picked {
            repository,
            author: user(author),
            reviewer: user(reviewer),
        },
    }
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
    /// The repository's name, or "unknown repository" when the one `lorehub.list` page did not hold it; none on a repository's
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
    /// Each reviewer's verdict ("jonas.l: approved") of a list asked [`ListFilter::with_review_state`]; empty without it.
    reviewers: Vec<Chip>,
    /// "Ready to merge" or "N approvals" of a list asked the review state; none without it.
    merge: Option<Chip>,
}

/// A badge: its text and tone.
#[derive(Serialize)]
pub(crate) struct Chip {
    text: String,
    /// `ok`, `err` or `plain`.
    tone: &'static str,
}

#[derive(Serialize)]
struct Lists {
    tabs: Vec<Link>,
    /// The Review requested, Mine and All buttons of the cross-repository list.
    who: Vec<Link>,
    /// The filter form: its target, the state and button it keeps, and its selects.
    action: String,
    hidden: Vec<Hidden>,
    selects: Vec<Select>,
    rows: Vec<Row>,
    state: &'static str,
    total: i64,
    /// The repository the foot names: on a repository's own list, or the Repository filter's.
    place: Option<String>,
    /// With a Repository filter, how many more the other repositories hold ([`Input::elsewhere`]).
    elsewhere: Option<i64>,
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
    /// "6 repositories" of the one `lorehub.list` page read; none when it failed.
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

/// The list at `base` on state `tab`, with filter `who` when given and the filters `picked`, from `cursor` (empty: the
/// first page) after the pages of `trail`.
fn list_href(base: &str, tab: &str, who: Option<Who>, picked: &Picked, cursor: &str, trail: &[String]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("tab", tab);
    if let Some(who) = who {
        query.append_pair("who", who.key());
    }
    for (key, value) in [
        ("repo", &picked.repository),
        ("author", &picked.author),
        ("reviewer", &picked.reviewer),
    ] {
        if !value.is_empty() {
            query.append_pair(key, value);
        }
    }
    if !cursor.is_empty() {
        query.append_pair("cursor", cursor);
        if !trail.is_empty() {
            query.append_pair("trail", &trail_text(trail));
        }
    }
    format!("{base}?{}", query.finish())
}

/// The page before the asked one: none on the first page, the first page after the second, else the trail's last.
fn newer(asked: &Asked, base: &str, who: Option<Who>) -> Option<String> {
    if asked.cursor.is_empty() {
        return None;
    }
    let (cursor, trail) = asked
        .trail
        .split_last()
        .map_or(("", &[][..]), |(last, before)| (last.as_str(), before));
    Some(list_href(base, asked.tab, who, &asked.picked, cursor, trail))
}

/// The page after the asked one, from `next`: its trail is the asked one's plus the asked cursor.
fn older(asked: &Asked, base: &str, who: Option<Who>, next: &str) -> Option<String> {
    if next.is_empty() {
        return None;
    }
    let mut trail = asked.trail.clone();
    if !asked.cursor.is_empty() {
        trail.push(asked.cursor.clone());
    }
    Some(list_href(base, asked.tab, who, &asked.picked, next, &trail))
}

/// One option of a filter select.
#[derive(Serialize)]
struct Choice {
    value: String,
    label: String,
    on: bool,
}

/// A filter select of the toolbar: its first option, `label` alone, keeps every merge request.
#[derive(Serialize)]
struct Select {
    name: &'static str,
    label: &'static str,
    choices: Vec<Choice>,
}

/// A query value the filter form carries unchanged.
#[derive(Serialize)]
struct Hidden {
    name: &'static str,
    value: &'static str,
}

/// What a picked user no row of the page names shows: the page holds no handle for them.
const CHOSEN_USER: &str = "the chosen user";

/// The people a user filter offers: the caller `me` (id, handle) first (none when the read is public: no user ids), then the authors of `rows` by handle; the
/// picked one, `picked`, drawn selected (review.list rows carry no reviewers, so the authors stand for them too).
fn people<'a>(me: Option<(&str, &str)>, rows: impl Iterator<Item = &'a MergeRequest>, picked: &str) -> Vec<Choice> {
    let mut people: Vec<(String, String)> = Vec::new();
    for mr in rows {
        let known = me.is_some_and(|me| mr.author_id == me.0) || people.iter().any(|(id, _)| *id == mr.author_id);
        if !mr.author_id.is_empty() && !mr.author_handle.is_empty() && !known {
            people.push((mr.author_id.clone(), mr.author_handle.clone()));
        }
    }
    people.sort_by(|a, b| a.1.cmp(&b.1));
    if let Some(me) = me {
        people.insert(0, (me.0.to_string(), me.1.to_string()));
    }
    if !picked.is_empty() && !people.iter().any(|(id, _)| id == picked) {
        people.push((picked.to_string(), CHOSEN_USER.to_string()));
    }
    people
        .into_iter()
        .map(|(value, label)| Choice {
            on: value == picked,
            value,
            label,
        })
        .collect()
}

/// The Repository filter's choices: every repository of `names` by name, the picked one, `picked`, drawn selected.
fn repositories(names: &HashMap<String, String>, picked: &str) -> Vec<Choice> {
    let mut choices: Vec<Choice> = names
        .keys()
        .map(|id| Choice {
            value: id.clone(),
            label: name_of(names, id),
            on: id == picked,
        })
        .collect();
    if !picked.is_empty() && !names.contains_key(picked) {
        choices.push(Choice {
            value: picked.to_string(),
            label: name_of(names, picked),
            on: true,
        });
    }
    choices.sort_by(|a, b| a.label.cmp(&b.label));
    choices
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
pub(crate) fn row(
    mr: &MergeRequest,
    repository: Option<String>,
    branch: &dyn Fn(&str, &str) -> String,
    now: u64,
) -> Row {
    let at = format!("/r/{}", segment(&mr.repository));
    Row {
        title: mr.title.clone(),
        href: format!("{at}/mr/{}", segment(&mr.id)),
        number: mr.number,
        draft: mr.draft,
        labels: mr.labels.clone(),
        repository,
        // A deleted branch is in no listing: review kept its name.
        source: match branch(&mr.repository, &mr.source_branch) {
            unknown if unknown == UNKNOWN_BRANCH && !mr.source_branch_name.is_empty() => mr.source_branch_name.clone(),
            listed => listed,
        },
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
        reviewers: Vec::new(),
        merge: None,
    }
}

/// `row` with the reviewer chips and merge state of `state` (the one `review.list` answered for its merge request),
/// leaving out the reviewer `except` (the caller, on the Review requested panel). Merge reads "Ready to merge" when
/// the author may merge, else the approvals count: the list does not carry the count the rules require.
pub(crate) fn with_review_state(mut row: Row, state: &ListReviewState, except: Option<&str>) -> Row {
    row.reviewers = state
        .reviewers
        .iter()
        .filter(|reviewer| except.is_none_or(|id| reviewer.user_id != id))
        .map(|reviewer| {
            let shown = reviewer_row(reviewer);
            let tone = match shown.class {
                "approved" => "ok",
                "changes" => "err",
                _ => "plain",
            };
            Chip {
                text: format!("{}: {}", shown.handle, shown.label.to_lowercase()),
                tone,
            }
        })
        .collect();
    row.merge = Some(if state.merge_allowed {
        Chip {
            text: "Ready to merge".to_string(),
            tone: "ok",
        }
    } else {
        let n = state.approvals;
        Chip {
            text: format!("{n} approval{}", if n == 1 { "" } else { "s" }),
            tone: "plain",
        }
    });
    row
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
    /// With a Repository filter, the merge requests of the asked tab and filter in the other repositories; none
    /// without one, or when their count failed or ran late.
    elsewhere: Option<i64>,
    /// The Repository filter's names, none on a repository's own list.
    names: Option<&'a HashMap<String, String>>,
    /// The caller's user id and handle, the first choice of the user filters; none on a public read, which has no
    /// user filters.
    me: Option<(&'a str, &'a str)>,
    /// A cross row's repository name, none on a repository's own list.
    name: &'a dyn Fn(&str) -> Option<String>,
    /// A row's branch name by its repository and branch id.
    branch: &'a dyn Fn(&str, &str) -> String,
    now: u64,
}

/// The noun of `tab` for a count of several: "drafts" for the drafts tab, the state itself for the others.
fn plural(tab: &str) -> &str {
    if tab == "draft" {
        "drafts"
    } else {
        tab
    }
}

/// The toolbar's filter selects: Repository on the cross-repository list, then Author unless Mine fixes it and Reviewer
/// unless Review requested does.
fn selects(input: &Input<'_>) -> Vec<Select> {
    let Input {
        asked,
        listed,
        merged,
        names,
        me,
        ..
    } = input;
    let shown = || listed.items.iter().chain(merged.iter().flatten());
    let mut selects = Vec::new();
    if let Some(names) = names {
        selects.push(Select {
            name: "repo",
            label: "Repository",
            choices: repositories(names, &asked.picked.repository),
        });
    }
    let cross = !input.who.is_empty();
    if me.is_some() && !(cross && asked.who == Who::Mine) {
        selects.push(Select {
            name: "author",
            label: "Author",
            choices: people(*me, shown(), &asked.picked.author),
        });
    }
    if me.is_some() && !(cross && asked.who == Who::Review) {
        selects.push(Select {
            name: "reviewer",
            label: "Reviewer",
            choices: people(*me, shown(), &asked.picked.reviewer),
        });
    }
    selects
}

fn lists(input: Input<'_>) -> Lists {
    let selects = selects(&input);
    let Input {
        asked,
        base,
        who,
        listed,
        merged,
        place,
        elsewhere,
        name,
        branch,
        now,
        ..
    } = input;
    let filter = (!who.is_empty()).then_some(asked.who);
    let mut hidden = vec![Hidden {
        name: "tab",
        value: asked.tab,
    }];
    if let Some(filter) = filter {
        hidden.push(Hidden {
            name: "who",
            value: filter.key(),
        });
    }
    let tabs = TABS
        .into_iter()
        .map(|(key, label)| Link {
            label: label.to_string(),
            count: Some(of(&listed.counts, key)),
            href: list_href(base, key, filter, &asked.picked, "", &[]),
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
            href: list_href(base, asked.tab, Some(w), &asked.picked, "", &[]),
            on: w == asked.who,
        })
        .collect();
    let rows = listed
        .items
        .iter()
        .map(|mr| row(mr, name(&mr.repository), branch, now))
        .collect();
    Lists {
        tabs,
        who,
        action: base.to_string(),
        hidden,
        selects,
        rows,
        state: asked.tab,
        total: of(&listed.counts, asked.tab),
        place,
        elsewhere,
        newer: newer(asked, base, filter),
        older: older(asked, base, filter, &listed.next_cursor),
        merged: merged.map(|items| {
            items
                .iter()
                .map(|mr| row(mr, name(&mr.repository), branch, now))
                .collect()
        }),
    }
}

/// The counts `filter` keeps (`review.list`, one row read); none when the read fails, which marks the page partial.
async fn counts(review: &Review<'_>, filter: ListFilter<'_>) -> Option<StateCounts> {
    match review.list(&filter, "", 1).await {
        Ok(page) => Some(page.counts),
        Err(error) => {
            crate::read_budget::failed("the counts of a merge request filter", &error);
            None
        }
    }
}

/// The Recently merged panel's rows `filter` keeps, read on the Open tab only; none when the read fails, which marks
/// the page partial.
async fn recent(review: &Review<'_>, tab: &str, filter: ListFilter<'_>) -> Option<Vec<MergeRequest>> {
    if tab != "open" {
        return None;
    }
    match review.list(&filter, "", RECENT).await {
        Ok(page) => Some(page.items),
        Err(error) => {
            crate::read_budget::failed("the recently merged merge requests", &error);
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
    let picked = &asked.picked;
    let filter = asked.who.filter(me, asked.tab, picked);
    let listed = review.list(&filter, &asked.cursor, PAGE);
    let others = futures::future::join_all(Who::EVERY.into_iter().filter(|w| *w != asked.who).map(|w| {
        let review = &review;
        let tab = asked.tab;
        async move { (w, counts(review, w.filter(me, tab, picked)).await) }
    }));
    let merged = recent(&review, asked.tab, asked.who.filter(me, "merged", picked));
    // The foot's "the other N are in other repositories": the same filter in every repository.
    let unpicked = Picked {
        repository: String::new(),
        ..picked.clone()
    };
    let across = async {
        if picked.repository.is_empty() {
            return None;
        }
        budgeted_counts(&review, &asked.who.filter(me, asked.tab, &unpicked))
            .await
            .map(|counts| of(&counts, asked.tab))
    };
    let (listed, others, merged, names, across) =
        tokio::join!(listed, others, merged, portal.gateway.repository_names(&token), across);
    let listed = match listed {
        Ok(listed) => listed,
        Err(error) => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
    };
    let (mut names, readable) = readable(names, "the merge request list");
    let rows = || listed.items.iter().chain(merged.iter().flatten());
    let named = names.complete(
        &portal,
        &session,
        rows()
            .map(|mr| mr.repository.as_str())
            .chain([picked.repository.as_str()]),
    );
    let ((), branches) = tokio::join!(named, names_by_repository(&portal, &session, ends_of(rows())));
    let name = |id: &str| Some(names.name_of(id));
    let branch = |repository: &str, id: &str| name_in(branches.get(repository).map(|named| &named.names), id);
    let who = Who::EVERY
        .into_iter()
        .map(|w| match others.iter().find(|(other, _)| *other == w) {
            Some((_, counts)) => (w, *counts),
            None => (w, Some(listed.counts)),
        })
        .collect();
    let total = of(&listed.counts, asked.tab);
    let place = (!picked.repository.is_empty()).then(|| names.name_of(&picked.repository));
    let elsewhere = across.map(|across| (across - total).max(0));
    let lists = lists(Input {
        asked: &asked,
        base: "/merge-requests",
        who,
        listed,
        merged,
        place,
        elsewhere,
        names: Some(&names.by_id),
        me: Some((me, &session.handle)),
        name: &name,
        branch: &branch,
        now: now_ms(),
    });
    let model = AcrossPage {
        title: "Merge requests",
        user: signed_in(&portal, Some(&session)).await,
        nav: asked.who.key(),
        readable,
        lists,
    };
    page(&portal, "merge-requests.html", &model)
}

async fn in_repository(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Path(id): Path<String>,
    params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
    let mut asked = asked(params);
    // A repository's own list has no Repository filter: its links never carry one.
    asked.picked.repository.clear();
    let session = session.as_deref();
    // The page's own list counts the open merge requests, drafts included, the tab shows.
    let opened = match open_counting(&portal, session, &id, false).await {
        Ok(opened) => opened,
        Err(error) => return failed(&portal, session, &error).await,
    };
    let bearer = opened.bearer(session).await;
    if bearer.is_none() {
        // review.publicList refuses a user filter.
        asked.picked.author.clear();
        asked.picked.reviewer.clear();
    }
    let built = async {
        let hex = RepositoryId::parse(&id).ok_or(BrowseError::NotFound)?.hex();
        let review = portal.gateway.review_as(bearer.as_deref());
        let picked = Picked {
            repository: hex.clone(),
            ..asked.picked.clone()
        };
        let filter = Who::All.filter("", asked.tab, &picked);
        let merged = Who::All.filter("", "merged", &picked);
        let (listed, merged) = tokio::join!(
            review.list(&filter, &asked.cursor, PAGE),
            recent(&review, asked.tab, merged)
        );
        let listed = listed?;
        let mut branches = names(opened.branches.entries.iter().chain([&opened.default_branch]));
        if opened.branches.cut {
            let shown = ends_of(listed.items.iter().chain(merged.iter().flatten()))
                .into_iter()
                .map(|(_, id)| id);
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
            elsewhere: None,
            names: None,
            me: session
                .filter(|_| bearer.is_some())
                .map(|session| (session.user_id.as_str(), session.handle.as_str())),
            name: &|_| None,
            branch: &|_, id| name_in(Some(&branches), id),
            now: now_ms(),
        });
        Ok::<_, BrowseError>(RepoPage {
            title: format!("{} merge requests", repo.name),
            user: signed_in(&portal, session).await,
            repo,
            tab: "merge-requests",
            lists,
        })
    }
    .await;
    match built {
        Ok(model) => page(&portal, "repo-merge-requests.html", &model),
        Err(error) => failed(&portal, session, &error).await,
    }
}

#[cfg(test)]
#[path = "review_pages_tests.rs"]
mod tests;
