//! The new merge request form, `GET /r/{id}/mr/new?base=&head=` (a missing `base` is the repository's default branch),
//! and its `POST /r/{id}/mr/new`: review.create with the two branches by id (the form names them), the title, the
//! description, draft, the labels and the reviewers by handle. The form checks the session's CSRF token before any call and sends review.create once, since it is not safe
//! to send twice: an open it took answers 303 to the new merge request's page, so a reload never sends it again; a
//! refusal is the form again with the refusal as a banner over the values sent, and a Conflict (an open merge request
//! of these branches exists) links that merge request when the form found it, else the repository's open ones. When
//! both branches name branches that differ, the form looks for an open merge request (a draft too) of the two among
//! the repository's `review.list` pages under [`COUNT_BUDGET`] (review.list cannot filter by branch) and links it in a
//! banner. The Write / Preview switch and the Update button are POSTs of the form with `show`: Preview renders the
//! description through [`markdown::render`] and keeps its text in a hidden field, Write gives the text box back, Update
//! draws the form again for the branches chosen, on the side `side` names; none of them calls review.create.
//!
//! Reviewers are the check boxes of `lorehub.reviewerCandidates` plus a text field; the list not read in time leaves
//! the field alone. A pick the list does not hold moves into the field, and each handle is sent once. Beside the form
//! stands the [`change_summary`] of the two branches.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use lore_wire::lore::model::v1::Branch;

use crate::branch_names::{id_of, picker_names};
use crate::browse_pages::{failed, now_ms, open_counting, page, signed_in, Opened, COUNT_BUDGET};
use crate::change_summary::{changes, summary, Summary, SUMMARY_TIME};
use crate::gateway::review::{ListFilter, MergeRequest, NewMergeRequest, Review};
use crate::gateway::{OpError, LOCK_PAGE, REVIEW_PAGE};
use crate::lock_rows::{held_within, merged_paths, HeldRow};
use crate::lore::browse::BrowseError;
use crate::lore::{BranchQuery, RepositoryId};
use crate::manage_pages::Banner;
use crate::markdown;
use crate::merge_box::{Mergeability, Mergeable, Unknown};
use crate::merge_request_pages::{checked, comma_list, query_value, refusal, token, when};
use crate::merge_request_revisions::fork_of;
use crate::pages::encode_path;
use crate::read_budget;
use crate::review_pages::segment;
use crate::session::Session;
use crate::views::User;
use crate::webhooks_pages::Fields;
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

/// `reviewapi::MAX_REVIEWERS`: the most reviewers review.create takes.
const MAX_REVIEWERS: usize = 16;

/// What review.create answers, as Invalid, for a reviewer handle that names no user or one who may not review.
const UNKNOWN_REVIEWER: &str = "no user with that reviewer handle";

#[derive(Default)]
struct NewForm {
    csrf: Option<String>,
    base: String,
    head: String,
    title: String,
    description: String,
    /// Present when the box is ticked.
    draft: Option<String>,
    labels: String,
    /// The text field of handles, comma-separated.
    reviewers: String,
    /// The ticked check boxes.
    picked: Vec<String>,
    /// `update`, `preview` or `write` from a button that sends nothing: the form again.
    show: Option<String>,
    /// The description's side the form showed, which Update keeps.
    side: String,
}

impl NewForm {
    fn parse(body: &[u8]) -> NewForm {
        let fields = Fields::parse(body);
        let sent = |name: &str| fields.first(name).map(str::to_string);
        NewForm {
            csrf: sent("csrf"),
            base: fields.text("base"),
            head: fields.text("head"),
            title: fields.text("title"),
            description: fields.text("description"),
            draft: sent("draft"),
            labels: fields.text("labels"),
            reviewers: fields.text("reviewers"),
            picked: fields.all("reviewer"),
            show: sent("show"),
            side: fields.text("side"),
        }
    }
}

/// One check box of the reviewer list.
#[derive(Serialize)]
struct Candidate {
    handle: String,
    checked: bool,
}

/// The reviewer list.
#[derive(Serialize)]
struct Candidates {
    rows: Vec<Candidate>,
    picked: usize,
    /// The list leaves holders out; it names up to 100.
    cut: bool,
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
    /// The ticked handles the form sent.
    #[serde(skip)]
    picked: Vec<String>,
    /// The check boxes; none when the list was not read or holds nobody.
    candidates: Option<Candidates>,
    /// The list could not be read.
    unlisted: bool,
    /// The picks the list no longer holds, moved into the text field.
    moved: String,
    /// What is wrong with the reviewers, under the text field.
    reviewers_error: &'static str,
    /// The change summary; none while the two do not name branches that differ.
    summary: Option<Summary>,
    /// What the target branch asks for.
    asks: Option<Asks>,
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

/// The line under Reviewers: what the target branch asks for.
#[derive(Serialize)]
struct Asks {
    branch: String,
    /// "2 approvals"; none when the branch asks for none.
    approvals: Option<String>,
    /// "2 verdicts", the round limit.
    verdicts: String,
}

/// What a request into the branch `base` of `opened` (repository `id`) needs (`review.rules`), read within
/// [`COUNT_BUDGET`]; none while review is not required, or when the rules or the branch are not read.
async fn asks(portal: &Portal, session: &Session, id: &str, opened: &Opened<'_>, base: &str) -> Option<Asks> {
    let repository = RepositoryId::parse(id)?.hex();
    let token = token(session).await;
    let review = portal.gateway.review(&token);
    let rules = read_budget::within(COUNT_BUDGET, "the merge rules", review.rules(&repository)).await?;
    if !rules.review_required {
        return None;
    }
    let numbers = rules.branch_approvals.map(|a| a.branches).unwrap_or_default();
    let mut required = rules.approvals_required;
    if !numbers.is_empty() {
        let target = match branch_of(opened, base).await {
            Ok(target) => id_of(&target?),
            Err(error) => {
                read_budget::failed(&format!("the target branch {base:?}"), &error);
                return None;
            }
        };
        if let Some(own) = numbers.iter().find(|b| b.branch == target) {
            required = own.approvals;
        }
    }
    let counted = |n: i64, one: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    };
    Some(Asks {
        branch: base.to_string(),
        approvals: (required > 0).then(|| counted(required, "approval")),
        verdicts: counted(rules.round_limit, "verdict"),
    })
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
pub(crate) async fn branch_of(opened: &Opened<'_>, name: &str) -> Result<Option<Branch>, BrowseError> {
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
    summary: Option<Summary>,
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
    let summarized = async {
        let deadline = tokio::time::Instant::now() + SUMMARY_TIME;
        let fork = fork_of(&source, &target);
        let forked = fork.is_some();
        let changes = changes(&opened.repo, &target, &source, fork, false, deadline, Some(deadline)).await;
        summary(changes, forked)
    };
    let (merged, held, existing, summary) = tokio::join!(
        opened.repo.merge_diff(target.latest.clone(), source.latest.clone()),
        held,
        found,
        summarized
    );
    let (mergeability, changed) = match merged {
        Ok(merge) => (Mergeability::of(&merge.diff), merged_paths(&merge.changes)),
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
        summary: Some(summary),
    }
}

/// The handles of those who may review repository `id` and whether the list leaves some out; none when a gateway or
/// key without the op, a refusal, a failure or [`COUNT_BUDGET`] keeps them. The form works without them, so it is
/// only logged.
async fn candidates(portal: &Portal, session: &Session, id: &str) -> Option<(Vec<String>, bool)> {
    let repository = RepositoryId::parse(id)?;
    let token = token(session).await;
    let read = portal.gateway.reviewer_candidates(&token, &repository);
    match tokio::time::timeout(COUNT_BUDGET, read).await {
        Ok(Ok(listed)) => Some((listed.handles, listed.more)),
        Ok(Err(error)) => {
            tracing::warn!(
                "the reviewers of repository {} could not be read: {error}",
                repository.hex()
            );
            None
        }
        Err(_) => {
            tracing::warn!("the reviewers of repository {} were not read in time", repository.hex());
            None
        }
    }
}

/// `model` with the reviewer list `listed`: a pick on it is ticked, any other moves into the text field.
fn picking(model: NewPage, listed: Option<(Vec<String>, bool)>) -> NewPage {
    let (handles, cut) = match &listed {
        Some((handles, cut)) => (handles.as_slice(), *cut),
        None => (&[][..], false),
    };
    let mut reviewers = model.reviewers.clone();
    let typed = comma_list(&reviewers);
    let mut gone: Vec<&str> = Vec::new();
    for pick in &model.picked {
        if handles.contains(pick) || typed.contains(pick) || gone.contains(&pick.as_str()) {
            continue;
        }
        gone.push(pick);
        if !reviewers.trim().is_empty() {
            reviewers.push_str(", ");
        }
        reviewers.push_str(pick);
    }
    let rows: Vec<Candidate> = handles
        .iter()
        .map(|handle| Candidate {
            handle: handle.clone(),
            checked: model.picked.contains(handle),
        })
        .collect();
    let picked = rows.iter().filter(|row| row.checked).count();
    NewPage {
        candidates: (!rows.is_empty()).then_some(Candidates { rows, picked, cut }),
        unlisted: listed.is_none(),
        // Only a list that was read can have lost a name.
        moved: if listed.is_some() {
            gone.join(", ")
        } else {
            String::new()
        },
        reviewers,
        ..model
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
    let (merging, listed, asks) = tokio::join!(
        merging(portal, session, id, opened, &base, &model.head),
        candidates(portal, session, id),
        asks(portal, session, id, opened, &base)
    );
    let Merging {
        merge,
        locked,
        existing,
        summary,
    } = merging;
    let model = picking(model, listed);
    let model = NewPage {
        asks,
        summary,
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
    body: Bytes,
) -> Response {
    let form = NewForm::parse(&body);
    if let Some(refusal) = checked(&portal, &session, form.csrf.as_deref(), &id, "create a merge request").await {
        return refusal;
    }
    if let Some(show) = form.show.clone() {
        let side = if show == "update" { &form.side } else { &show };
        let model = NewPage {
            previewing: side == "preview",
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
    let (labels, mut reviewers) = (comma_list(&form.labels), form.picked.clone());
    reviewers.extend(comma_list(&form.reviewers));
    // Once each, however it was named: review refuses a list that names one twice.
    let mut named = std::collections::HashSet::new();
    reviewers.retain(|handle| named.insert(handle.to_lowercase()));
    if reviewers.len() > MAX_REVIEWERS {
        let banner = Banner::err(format!(
            "At most {MAX_REVIEWERS} reviewers. {} are named. Nothing was created.",
            reviewers.len()
        ));
        let mut model = kept(form, Some(banner), String::new());
        model.reviewers_error = "Remove some handles or untick some people.";
        return filled(&portal, &session, &id, &opened, model, StatusCode::BAD_REQUEST).await;
    }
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
    let unknown_reviewer = matches!(&error, OpError::Invalid(reason) if reason == UNKNOWN_REVIEWER);
    let (status, mut banner) = match refusal(&portal, &session, error, "Creating a merge request", "new").await {
        Ok(refused) => refused,
        Err(page) => return *page,
    };
    // review names no handle, so the form says where to look.
    if unknown_reviewer {
        banner = Banner::err("One of the reviewers is unknown or may not review here. Nothing was created.");
    }
    let mut model = kept(form, Some(banner), open_href);
    if unknown_reviewer {
        model.reviewers_error = "Check the ticked people and the typed handles.";
    }
    filled(&portal, &session, &id, &opened, model, status).await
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
        picked: form.picked,
        ..NewPage::default()
    }
}

#[cfg(test)]
#[path = "merge_request_new_tests.rs"]
mod tests;
