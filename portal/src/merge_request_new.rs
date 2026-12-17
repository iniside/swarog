//! The new merge request form, `GET /r/{id}/mr/new?base=&head=` (a missing `base` is the repository's default branch),
//! and its `POST /r/{id}/mr/new`: review.create with the two branches by id (the form names them), the title, the
//! description, draft, the labels and the reviewers by handle. The form checks the session's CSRF token before any call and sends review.create once, since it is not safe
//! to send twice: an open it took answers 303 to the new merge request's page, so a reload never sends it again; a
//! refusal is the form again with the refusal as a banner over the values sent, and a Conflict (an open merge request
//! of these branches exists) links that merge request when the form found it, else the repository's open ones. When
//! both branches name branches that differ, the form looks for an open merge request (a draft too) of the two among
//! the repository's `review.list` pages under [`COUNT_BUDGET`] (review.list cannot filter by branch) and links it in a
//! banner. The Write / Preview switch is a POST of the form with `show`: Preview renders the description through
//! [`markdown::render`] and keeps its text in a hidden field, Write gives the text box back; neither calls review.

use std::sync::Arc;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use lore_wire::lore::model::v1::Branch;

use crate::branch_names::{id_of, picker_names};
use crate::browse_pages::{failed, now_ms, open_counting, page, signed_in, Opened, COUNT_BUDGET};
use crate::gateway::review::{ListFilter, MergeRequest, NewMergeRequest, Review};
use crate::gateway::{OpError, LOCK_PAGE, REVIEW_PAGE};
use crate::lock_rows::{changed, held_within, HeldRow};
use crate::lore::browse::BrowseError;
use crate::lore::{BranchQuery, RepositoryId};
use crate::manage_pages::Banner;
use crate::markdown;
use crate::merge_box::{merge_diff, Mergeability, Mergeable, Unknown};
use crate::merge_request_pages::{checked, comma_list, query_value, refusal, token, when};
use crate::pages::encode_path;
use crate::read_budget;
use crate::review_pages::segment;
use crate::session::Session;
use crate::views::User;
use crate::Portal;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route("/r/{id}/mr/new", get(view).post(create))
}

/// The two branch names; an empty base is the repository's default branch.
#[derive(Default, Deserialize)]
#[serde(default)]
struct NewParams {
    base: String,
    head: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NewForm {
    csrf: Option<String>,
    base: String,
    head: String,
    title: String,
    description: String,
    /// Present when the box is ticked.
    draft: Option<String>,
    labels: String,
    reviewers: String,
    /// `preview` or `write` from the Write / Preview switch: the form again, nothing sent.
    show: Option<String>,
}

/// The pages of each state [`existing`] reads, at [`REVIEW_PAGE`] rows each, before it gives up.
const EXISTING_PAGES: usize = 2;

/// An open merge request of the form's two branches.
#[derive(Debug, Serialize)]
struct Existing {
    number: i64,
    title: String,
    href: String,
}

#[derive(Default, Serialize)]
struct NewPage {
    title: String,
    user: Option<User>,
    repo_name: String,
    repo_href: String,
    base: String,
    head: String,
    banner: Option<Banner>,
    /// A Conflict's link to the repository's open merge requests; empty otherwise.
    open_href: String,
    /// The open merge request (or draft) of these two branches, when the form found it in time.
    existing: Option<Existing>,
    /// The Preview side of the description's switch is on: `preview` shows instead of the text box.
    previewing: bool,
    /// `description` rendered as markdown, when `previewing`.
    preview: String,
    mr_title: String,
    description: String,
    draft: bool,
    labels: String,
    reviewers: String,
    /// Every listed branch name, the default first: the Into and From selects' options.
    names: Vec<String>,
    /// The repository lists more branches than `names` holds: the branches are free-text inputs, since a select
    /// would hide the branches past the cap.
    cut: bool,
    /// The compare page of these two branches.
    compare_href: String,
    /// The labels `labels` holds, one chip each.
    label_chips: Vec<String>,
    /// Whether `head` merges into `base`, when both name branches that differ: the mergeable badge.
    merge: Option<Mergeable>,
    /// The locks others hold on the files the merge changes; none when none is locked, the branches were not both
    /// read or the locks were not read in time.
    locked: Option<Locked>,
}

/// The locked panel: the files others hold locks on that merging `head` into `base` changes.
#[derive(Serialize)]
struct Locked {
    /// "1 file is locked by someone else", "3 files are locked by others" ("3+" when the branch holds more locks than
    /// the page read).
    title: String,
    rows: Vec<HeldRow>,
    /// The diff was cut short or not read: `rows` are every lock others hold on the branch.
    whole_branch: bool,
}

/// The branch named `name` of `opened`: from its listing, else, when the listing is cut, one read by name; none for a
/// name no branch has.
async fn branch_of(opened: &Opened<'_>, name: &str) -> Result<Option<Branch>, BrowseError> {
    let listed = opened
        .branches
        .entries
        .iter()
        .chain([&opened.default_branch])
        .find(|branch| branch.name == name);
    if let Some(branch) = listed {
        return Ok(Some(branch.clone()));
    }
    if !opened.branches.cut || name.is_empty() {
        return Ok(None);
    }
    match opened.repo.branch(BranchQuery::Name(name.to_string())).await {
        Ok(branch) => Ok(Some(branch)),
        Err(BrowseError::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The id review keeps for the branch named `name` of `opened`: from its listing, else, when the listing is cut, one
/// read by name; none for a name no branch has.
async fn branch_named(opened: &Opened<'_>, name: &str) -> Result<Option<String>, BrowseError> {
    Ok(branch_of(opened, name).await?.map(|branch| id_of(&branch)))
}

/// The first open merge request of `state` (`open` or `draft`) in `filter`'s repository from branch id `source` into
/// `target`, among its first [`EXISTING_PAGES`] pages.
async fn found_in(
    review: &Review<'_>,
    filter: ListFilter<'_>,
    source: &str,
    target: &str,
) -> Result<Option<MergeRequest>, OpError> {
    let mut cursor = String::new();
    for _ in 0..EXISTING_PAGES {
        let page = review.list(&filter, &cursor, REVIEW_PAGE).await?;
        let pair = |mr: &MergeRequest| {
            mr.source_branch.eq_ignore_ascii_case(source) && mr.target_branch.eq_ignore_ascii_case(target)
        };
        if let Some(mr) = page.items.into_iter().find(pair) {
            return Ok(Some(mr));
        }
        if page.next_cursor.is_empty() {
            break;
        }
        cursor = page.next_cursor;
    }
    Ok(None)
}

/// The open merge request, a draft included, of `repository` (32 hex) from branch id `source` into `target`, read
/// within [`COUNT_BUDGET`]; none when there is none among the pages read, or the read fails or runs late.
async fn existing(
    portal: &Portal,
    session: &Session,
    repository: &str,
    source: &str,
    target: &str,
) -> Option<Existing> {
    let token = token(session).await;
    let review = portal.gateway.review(&token);
    let of = |state: &'static str| ListFilter {
        repository,
        state,
        ..ListFilter::default()
    };
    let read = async {
        match tokio::join!(
            found_in(&review, of("open"), source, target),
            found_in(&review, of("draft"), source, target)
        ) {
            (Ok(Some(mr)), _) | (_, Ok(Some(mr))) => Ok(Some(mr)),
            (Err(error), _) | (_, Err(error)) => Err(error),
            _ => Ok(None),
        }
    };
    let found = read_budget::within(COUNT_BUDGET, "the open merge requests of these branches", read).await??;
    Some(Existing {
        number: found.number,
        title: found.title,
        href: format!("/r/{}/mr/{}", segment(&found.repository), segment(&found.id)),
    })
}

/// What the form shows of its two branches once both are read.
#[derive(Default)]
struct Merging {
    merge: Option<Mergeable>,
    locked: Option<Locked>,
    existing: Option<Existing>,
}

/// Whether `head` merges into `base` (I8 is [`Mergeability::of`], as in the merge box), the locks others hold on the
/// files it changes and the open merge request of the two, read at once; none of them when the two do not name
/// branches that differ.
async fn merging(portal: &Portal, session: &Session, id: &str, opened: &Opened<'_>, base: &str, head: &str) -> Merging {
    if head.is_empty() || head == base {
        return Merging::default();
    }
    let (target, source) = match tokio::join!(branch_of(opened, base), branch_of(opened, head)) {
        (Ok(Some(target)), Ok(Some(source))) => (target, source),
        (Err(error), _) | (_, Err(error)) => {
            read_budget::failed(&format!("the branches {base:?} and {head:?}"), &error);
            return Merging::default();
        }
        _ => return Merging::default(),
    };
    let found = async {
        let repository = RepositoryId::parse(id)?.hex();
        existing(portal, session, &repository, &id_of(&source), &id_of(&target)).await
    };
    let held = async {
        let repository = RepositoryId::parse(id)?;
        held_within(portal, session, &repository, &source.name).await
    };
    let (merged, held, existing) = tokio::join!(
        merge_diff(&opened.repo, target.latest.clone(), source.latest.clone()),
        held,
        found
    );
    let (mergeability, changed) = match merged {
        Ok(diff) => (Mergeability::of(&diff), changed(&diff)),
        Err(error) => {
            read_budget::failed(&format!("the mergeability of {head:?} into {base:?}"), &error);
            (Mergeability::Unknown(Unknown::Failed), None)
        }
    };
    let locked = held
        .map(|held| held.on(changed.as_ref()))
        .filter(|held| !held.others.is_empty() || held.more)
        .map(|held| {
            let n = held.others.len();
            let title = match (n, held.more) {
                (1, false) => "1 file is locked by someone else".to_string(),
                (n, false) => format!("{n} files are locked by others"),
                (0, true) => format!("Files past the first {LOCK_PAGE} locks may be locked by others"),
                (n, true) => format!("{n}+ files are locked by others"),
            };
            let now = now_ms();
            let rows = held
                .others
                .into_iter()
                .map(|lock| HeldRow::of(lock, |text| when(text, now)))
                .collect();
            Locked {
                title,
                rows,
                whole_branch: held.whole_branch,
            }
        });
    Merging {
        merge: Some(Mergeable::from(mergeability)),
        locked,
        existing,
    }
}

/// The form for repository `id` over `model`'s values, with `status`; a repository the user cannot read is its page.
async fn render(portal: &Portal, session: &Session, id: &str, model: NewPage, status: StatusCode) -> Response {
    match open_counting(portal, Some(session), id, false).await {
        Ok(opened) => filled(portal, session, id, &opened, model, status).await,
        Err(error) => failed(portal, Some(session), &error).await,
    }
}

/// The form for `opened` (repository `id`) over `model`'s values, with `status`, the mergeable badge and the locked
/// panel of its branches.
async fn filled(
    portal: &Portal,
    session: &Session,
    id: &str,
    opened: &Opened<'_>,
    model: NewPage,
    status: StatusCode,
) -> Response {
    let base = if model.base.is_empty() {
        opened.default_branch.name.clone()
    } else {
        model.base.clone()
    };
    let view = opened.view(portal);
    let names = picker_names(&opened.default_branch, &opened.branches.entries);
    let compare_href = format!(
        "{}/compare?base={}&head={}",
        view.href,
        query_value(&base),
        query_value(&model.head)
    );
    let label_chips = comma_list(&model.labels);
    let preview = if model.previewing {
        markdown::render(&model.description, &view.href, "", "")
    } else {
        String::new()
    };
    let Merging {
        merge,
        locked,
        existing,
    } = merging(portal, session, id, opened, &base, &model.head).await;
    let model = NewPage {
        title: format!("New merge request · {}", view.name),
        user: signed_in(portal, Some(session)).await,
        repo_name: view.name,
        repo_href: view.href,
        base,
        names,
        cut: opened.branches.cut,
        compare_href,
        label_chips,
        merge,
        locked,
        existing,
        preview,
        ..model
    };
    let mut response = page(portal, "merge-request-new.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    params: Result<Query<NewParams>, QueryRejection>,
) -> Response {
    let NewParams { base, head } = params.map(|Query(params)| params).unwrap_or_default();
    render(
        &portal,
        &session,
        &id,
        NewPage {
            base,
            head,
            ..NewPage::default()
        },
        StatusCode::OK,
    )
    .await
}

async fn create(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    Form(form): Form<NewForm>,
) -> Response {
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "create a merge request").await {
        return refusal;
    }
    if let Some(show) = form.show.clone() {
        let model = NewPage {
            previewing: show == "preview",
            ..kept(form, None, String::new())
        };
        return render(&portal, &session, &id, model, StatusCode::OK).await;
    }
    let Some(repository) = RepositoryId::parse(&id).map(|id| id.hex()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let opened = match open_counting(&portal, Some(&session), &id, false).await {
        Ok(opened) => opened,
        Err(error) => return failed(&portal, Some(&session), &error).await,
    };
    let (source, target) = match tokio::join!(branch_named(&opened, &form.head), branch_named(&opened, &form.base)) {
        (Ok(Some(source)), Ok(Some(target))) => (source, target),
        (Err(error), _) | (_, Err(error)) => return failed(&portal, Some(&session), &error).await,
        (Ok(source), Ok(_)) => {
            let unknown = if source.is_none() { &form.head } else { &form.base };
            let banner = Banner::err(format!("There is no branch named \"{unknown}\"."));
            let model = kept(form, Some(banner), String::new());
            return filled(&portal, &session, &id, &opened, model, StatusCode::BAD_REQUEST).await;
        }
    };
    let (labels, reviewers) = (comma_list(&form.labels), comma_list(&form.reviewers));
    let new = NewMergeRequest {
        repository: &repository,
        source_branch: &source,
        target_branch: &target,
        title: &form.title,
        description: &form.description,
        draft: form.draft.is_some(),
        labels: &labels,
        reviewers: &reviewers,
    };
    let token = token(&session).await;
    let error = match portal.gateway.review(&token).create(&new).await {
        Ok(created) => {
            return Redirect::to(&format!("/r/{repository}/mr/{}", encode_path(&created.id))).into_response()
        }
        Err(error) => error,
    };
    let open_href = match &error {
        OpError::Conflict(_) => format!("/r/{repository}/merge-requests"),
        _ => String::new(),
    };
    let (status, banner) = match refusal(&portal, &session, error, "Creating a merge request", "new").await {
        Ok(refused) => refused,
        Err(page) => return *page,
    };
    filled(
        &portal,
        &session,
        &id,
        &opened,
        kept(form, Some(banner), open_href),
        status,
    )
    .await
}

/// The form over the values `form` sent, with `banner` and `open_href`.
fn kept(form: NewForm, banner: Option<Banner>, open_href: String) -> NewPage {
    NewPage {
        base: form.base,
        head: form.head,
        banner,
        open_href,
        mr_title: form.title,
        description: form.description,
        draft: form.draft.is_some(),
        labels: form.labels,
        reviewers: form.reviewers,
        ..NewPage::default()
    }
}

#[cfg(test)]
#[path = "merge_request_new_tests.rs"]
mod tests;
